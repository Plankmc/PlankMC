# Benchmarks

Measurements are only comparable on the same machine with the same settings. Record new rows,
never edit old ones. Commit ids and branch names in this file refer to the history before the source
was published.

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

- Machine: the Linux host (AMD Ryzen 5 5500U, 6 cores / 12 threads, 7 GB RAM, Linux 6.6),
  nothing else running; rustc 1.100.0.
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

## T1 baseline (2026-11-19)

- Machine: the Linux host (AMD Ryzen 5 5500U, 6 cores / 12 threads, 7.2 GB RAM, 12.6 GB
  swap, NVMe 84 % full, Linux 6.6); rustc 1.100.0, cargo-nextest 0.9.152, image
  `itzg/minecraft-server:java25`, Paper 26.3-256. Commit c65a827,
  `CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=6`.
- Always running: `plank-paper-reference` (0.6–1.2 GiB resident), `plank-paper-terrain`
  (0.8–0.95 GiB) and a desktop session. With no throwaway the host had about 4.0 GB used,
  3.2 GB available and 6.7 GB of swap in use; during the rebuilds below swap stood at
  7.1–8.3 GB.
- Docker suite totals come from the full runs of the same day (nextest output). The breakdowns
  come from single-suite runs with temporary timers around the throwaway lifecycle, the settle
  helpers and the quiet waits, plus `docker events` and `docker stats` sampling.

### Builds

| Build | Wall | Notes |
|---|---|---|
| `cargo nextest run --workspace --no-run`, nothing changed | 1.8 s | |
| `cargo nextest run -p plank-testkit --features docker --no-run`, nothing changed | 0.8 s | |
| Workspace test build after a checkout that touched `plank-world`, `plank-app`, `plank-config`, `plank-server`, `plank-testkit` and `plank-worldlab` (18:32) | 9 min 16 s | |
| Docker test build after the same checkout | 27 min 45 s | |
| Release `plank-worldlab` after the same change set (world lab log) | 7 min 54 s | |
| `plank-types/src/lib.rs` touched: workspace test build (20:13) | 1 min 41 s | 84 units, every workspace crate; longest unit the `plank-app` unit-test binary, 65.6 s |
| `plank-types/src/lib.rs` touched: Docker test build | 7 min 5 s | 46 units; the 14 library units done after 13 s, the rest is the 30 test binaries |
| `plank-testkit` library and 5 Docker test binaries, nothing else running | 18.7 s | library 3.4 s; each binary 2.3–15.2 s, link included |
| `plank-testkit` library and the other 25 Docker test binaries, 6 jobs | 15 min 18 s | single links of 3–9 min |

| Test build | Binaries | Size | |
|---|---|---|---|
| Workspace | 73 | 5.7 GB | 18 over 100 MB (`plank-testkit`, `plank-worldlab`, `plank-app`, `plank-server`) |
| Docker (`-p plank-testkit --features docker`) | 30 | 6.9 GB | 195–243 MB each |

- Linker: the bundled `rust-lld` (LLD 23.1.5), rustc's default on x86_64 Linux. mold, a
  system lld or clang and sccache are not installed.
- A test binary of `plank-testkit` (`inventory_e2e`, 236 MB) is 82 % DWARF: `.debug_info`
  70 MB, `.debug_str` 65 MB, `.debug_loc` 30 MB, `.debug_line` 13 MB, `.debug_ranges` 13 MB,
  against 17 MB of `.text`. The dev profile keeps full debug info, also for the dependencies
  built at `opt-level = 2`.
- The two test builds share no workspace crate: with `-p plank-testkit --features docker`
  cargo resolves other features for 12 packages (`serde_core` and `memchr` default,
  `serde_json` `unbounded_depth`, `num-traits` `std`, `indexmap` `serde`, `getrandom`,
  `zeroize` `derive`, `regex-syntax` `unicode*`, `syn` `visit`, `crc32fast` default,
  `plank-ports` `testing`, `plank-testkit` `docker`), so everything above them is compiled a
  second time (13 s of library units in the 7 min 5 s build). Without the feature the 14
  Docker test files compile to empty binaries.
- The test binaries dominate. In the 7 min 5 s Docker build the 32 `plank-testkit` units sum
  to 2447 s: six binaries compiled and linked side by side took 300–332 s each, the others
  28–50 s. The same scope of rebuild varied by a factor of 4–5 with the memory state (9 min 16 s
  against 1 min 41 s, 27 min 45 s against 7 min 5 s).
- During the 18:32 rebuild the CPUs were 75–90 % idle and I/O pressure ("full") was about
  20 %; each `rust-lld` held 0.4–0.8 GB and wrote 1.4–1.6 GB for a 225 MB binary.
- `target/debug` holds 37 GB, 20 GB of it in 442 artifact directories of `plank-testkit`.

### Workspace tests

`cargo nextest run --workspace` (12 threads): 2470 tests, 93.1 s wall, 754.5 s of test time.
The 95 tests of 1 s or more take 583.8 s, the 39 of 5 s or more 452.6 s. By package:
`plank-testkit` 449.5 s (199 tests), `plank-world` 92.8 s, `plank-app` 92.4 s, `plank-anvil`
41.6 s, `plank-worldlab` 37.1 s, `plank-game` 22.7 s. The slowest test starts after about 51 s
and is the last to finish.

| Test | Time |
|---|---|
| `plank-world` `light::tests::prop::incremental_equals_from_scratch` | 42.0 s |
| `plank-testkit::inventory_e2e` `join_and_window_zero_clicks` | 23.8 s |
| `plank-testkit::blocks_e2e` `survival_stone_by_hand_follows_the_wall_clock` | 20.7 s |
| `plank-testkit::inventory_e2e` `thrown_items_are_picked_up_again_and_drops_kick` | 20.6 s |
| `plank-testkit::plank_e2e` `player_joins_flat_world_and_receives_chunks` | 16.7 s |
| `plank-anvil::codec_golden` `decode_never_panics_on_mutated_fixtures` | 15.4 s |
| `plank-testkit::persistence_e2e` `a_new_world_keeps_players_and_chunks_across_a_restart` | 15.2 s |
| `plank-testkit::inventory_e2e` `crafting_table_recipe_book_and_place_recipe_limiter` | 14.6 s |
| `plank-testkit::persistence_e2e` `unloaded_chunks_reach_disk_before_shutdown` | 14.4 s |
| `plank-testkit::world_e2e` `cancelling_pregeneration_returns_none_and_releases_the_lock` | 14.3 s |
| `plank-testkit::movement_e2e` `creative_players_are_not_kicked_for_flying` | 11.6 s |
| `plank-testkit::movement_e2e` `allow_flight_keeps_floating_players` | 11.5 s |
| `plank-testkit::world_e2e` `stored_chunks_are_reloaded_not_regenerated` | 11.4 s |
| `plank-world` `light::tests::states::three_by_three_by_three_rule` | 11.1 s |
| `plank-testkit::persistence_e2e` `pregenerated_chunks_are_served_without_rewrites` | 11.0 s |
| `plank-testkit::movement_e2e` `floating_survival_players_are_kicked_for_flying` | 10.8 s |
| `plank-testkit::persistence_e2e` `a_dead_player_respawns_and_keeps_its_keys` | 9.9 s |
| `plank-testkit::persistence_e2e` `a_refused_player_file_joins_at_spawn_and_stays_untouched` | 9.8 s |
| `plank-testkit::inventory_e2e` `chest_and_inventory_survive_a_restart` | 9.6 s |
| `plank-testkit::persistence_e2e` `a_duplicate_login_kicks_the_first_session_after_saving_it` | 9.6 s |

### Docker suites

One test at a time (test group `docker`). Every M6–M7 suite runs its Plank half, then its
Paper half. A *settle* reads each player until no rendered packet arrived for a quiet period:
700 ms per player, one player after the other (`inventory_cases`); 500 ms slices, both
players at once (`differential_blocks.rs`); any packet restarts the 800 ms window, one player
after the other (`differential_commands.rs`).

| Test | Time | Paper starts | Where the time goes |
|---|---|---|---|
| `commands_differential` | 1013–1074 s | 1 | 536 quiet waits 970 s (96 %). Plank half 290 s: 266 waits, mean 1.04 s. Paper half 722 s (start 18.7 s): 270 waits, mean 2.56 s, median 2.0 s, 81 at the 5 s cap |
| `blocks_differential` | 579–580 s | 1 | 364 settles 356 s (61 %, median 1.00 s = two slices). 6 quiet waits of 1.5 s take 104 s: both Paper joins run to their 20 s cap, both rejoin captures to 30 s. Paper start 20.2 s with a fixed 2 s sleep. Plank half 256 s, Paper half 324 s |
| `inventory_differential` | 539–541 s | 1 | not instrumented; the Paper container was alive 272 s |
| `containers_differential` | 424–427 s | 2 | 519 per-player settles 373 s (87 %, mean 719 ms against 700 ms of quiet). 2 starts 38 s. Plank 163 s, Paper 218 s, Plank cross-load 18 s, Paper cross-load 28 s |
| `recipes_differential` | 120 s | 1 | 116 settles 81 s (67 %, mean 0.70 s), fixed waits 14.6 s, start 18.2 s, fixed 2 s sleep. Plank half 50 s, Paper half 69 s |
| `terrain_world_parity` | 124–125 s | 3 | settle procedure about 22 s |
| `movement_checks_match_paper` | 85 s | 1 | |
| `admin_files_differential` | 80 s | 2 | |
| `flat_world_parity` | 70 s | 1, restarted once | |
| `signed_chat_matches_paper` | 62 s | 1 | |
| `differential` (4 M2 tests) | 61 s | 0 | the long-lived reference container; joins wait out its 4 s throttle |
| `movement_relay`, `join_and_quit`, `chat` (multiplayer) | 47, 43, 43 s | 1 each | |
| `plank_world_opens_in_paper`, `vanilla_layout_import_opens_in_paper` | 45, 27 s | 1 each | |
| `online_login`, `prevent_proxy_connections` | 32, 22 s | 1 each | |
| `bungee_forwarding`, `velocity_forwarding` | 25, 24 s | 1 each | |
| `paper_smoke` | 36–41 s | 1, restarted once | |
| `differential_interop` (2) | 7 s | 0 | JDK containers |
| **Total** | **3575 s (59.6 min)** | **24 containers, 26 starts** | |

### Paper startup

A `ThrowawayPaper` start, measured in `paper_smoke` on a quiet host (ranges: the suites above):

| Phase | Time |
|---|---|
| `RuntimeCache::ensure` (`docker exec ls` in the reference container) | 0.07–0.49 s |
| `docker create` | 0.12–1.30 s |
| Runtime copy (216 MB: jar, `libraries/`, `cache/`, `versions/`, `config/`) | 0.6–2.3 s |
| World, `bukkit.yml`, `paper-global.yml` and extra files | 0–2.2 s |
| `docker start` | 0.3–0.5 s |
| itzg init until `server.properties` is written | 3.9 s |
| Until the JVM's first line | about 1 s |
| Paper boot (its `Done`) | 8.9 s; 7.9 s mean, 7–11 s over 102 starts |
| `Done` until Docker reports healthy (`mc-health`, every 2 s) | 2.7 s |
| Until the harness notices (polls every 2 s) | 0.5 s |
| **`ThrowawayPaper::start`** | **21.4 s; 18.0–20.2 s in the suites** |
| Clean stop (`docker stop`) | 1.0–1.5 s |
| Removal (`save_logs`, `docker rm -f -v`) | 0.1–0.9 s |

- Over the 102 starts logged that day, Paper spent 6.0 s from the JVM to `Loading properties`
  (class loading, DataConverter, data packs, 1866 advancements), 0.8 s preparing the level and
  at most 0.7 s on the spawn area. No start patched the jar: the paperclip output in `cache/`
  and `versions/` comes with the runtime cache.
- RCON through `docker exec rcon-cli` costs 57–90 ms per short command; the native client
  2–8 ms.

### Memory

| Process | Resident |
|---|---|
| Throwaway, `MEMORY=1500M` | peak 1.75–1.87 GiB (blocks 1.75, recipes 1.83, containers 1.86, commands 1.87); up to 370 % CPU while booting |
| Throwaway, `MEMORY=768M` | peak 1.09–1.15 GiB |
| World lab container, `MEMORY=2G` | 2.34 GiB once healthy |
| `plank-paper-reference`, `plank-paper-terrain` | 0.63–1.18 GiB, 0.78–0.95 GiB |

At `MEMORY=768M`, `paper_smoke` (36.2 s), `recipes_differential` (119.2 s),
`flat_world_parity` (70.2 s) and `terrain_world_parity` (123.9 s) pass in the same time as at
1500M, with no OutOfMemoryError in the logs. Free memory with the
long-lived containers up and no throwaway: 3.2 GB.

### World lab

- The milestone-close set of the same day (`run` on flat, flat with custom generator settings,
  noise `paper-gen` at radius 12 with two relights, `edits`, `run --plank-anvil`) took about
  7 minutes. Its five Paper containers were ready after 53–69 s each (`run` starts two at a
  time, `MEMORY=2G`); Chunky took 2.0 s for 289 chunks and 8.1 s for 625, the network captures
  6.5–12 s, Plank's generation and the comparisons under 1 s.
- One container started as the world lab starts it (`TYPE=PAPER`, Chunky from Modrinth), alone:
  healthy after 48.6 s. Paper jar download 12.8 s, Chunky download 4.4 s, configuration
  defaults downloaded from GitHub 4.5 s, the rest of the image init 4.2 s, `mojang_26.3.jar`
  download 7.7 s, patching 2.4 s, Paper boot 9.9 s, health check 2.7 s. Each container
  downloads and patches Paper again.

## T1 results (2026-11-19)

Same host and settings as the baseline, at the end of T1 (the five T1 changes integrated:
line-table debug info and two testkit test binaries, one build for gates and Docker, two
throwaway slots, cheaper Paper starts, filtered and concurrent settles). One full batch run,
every stage after `rm -rf target/debug`:

| Stage | Baseline | T1 |
|---|---|---|
| Policy gates and both clippy runs (check builds from cold) | part of ~7 min | 80 s |
| Test build, workspace and Docker together (`--workspace --features plank-testkit/docker --no-run`, cold) | 9 min 16 s + 27 min 45 s after a wide checkout | 63 s |
| Workspace tests (2491 tests) | 93.1 s | 66.1 s |
| Rebuild after touching `plank-types` (workspace / Docker) | 101 s / 425 s | 31 s / 17 s |
| Test binaries on disk | 5.7 GB + 6.9 GB | 1.06 GB |
| Release `plank-worldlab` | 7 min 54 s | 72 s (partly warm) |
| Docker suites, all 29 (`--profile docker --run-ignored all`) | 3575 s (59.6 min), one at a time | 700 s (11.7 min) wall, 1367 s of test time, two slots |
| World lab milestone set (`run --plank-anvil`, `run`, `edits`) | about 7 min | 127 s |
| World lab Docker tests (`-p plank-worldlab --features docker`, one at a time) | not measured | 213 s |
| **Whole batch** (rows above, serial) | **well over an hour** | **about 22 min** |

| Docker test | Baseline | T1 (in the two-slot run) |
|---|---|---|
| `commands_differential` | 1013–1074 s | 101 s (107–108 s alone) |
| `admin_files_differential` | 80 s | 78 s (46 s alone) |
| `blocks_differential` | 579–580 s | 184 s |
| `inventory_differential` | 539–541 s | 165 s |
| `containers_differential` | 424–427 s | 127 s |
| `recipes_differential` | 120 s | 45 s |
| `terrain_world_parity` | 124–125 s | 117 s |
| `movement_checks_match_paper` | 85 s | 83 s |
| `flat_world_parity` | 70 s | 64 s |
| `signed_chat_matches_paper` | 62 s | 58 s |
| `differential` (4 M2 tests) | 61 s | 22 s |
| `paper_smoke` | 36–41 s | 34 s |

- `ThrowawayPaper::start`: 18–21 s → 13.4–15.1 s (one tar copy, the `Done` line instead of a
  health check, a JDK AOT cache); a throwaway peaks at 1.1–1.2 GiB at `MEMORY=768M` instead of
  1.75–1.87 GiB. With two throwaways up next to the long-lived containers, the lowest free
  memory sampled was 632 MB.
- World lab containers start from the runtime cache with no network: ready after about 22 s
  instead of 49–78 s.
- The slowest suites are now bound by their Paper half: Paper's start (13–15 s) plus one
  quiet window per step.

## 2026-11-29 — M12: no pregeneration by default

- Machine: a Linux build host (6 cores, 16 GB RAM), shared with other builds (load average 4–6
  during the runs).
- Plank: release build, offline, a **new** world each run, `level-seed` 12345, defaults
  otherwise. `plank-pregen-radius` now defaults to 0: like vanilla 26.3 and Paper (which have no
  spawn chunks any more), only the spawn search runs before `Done` and every other chunk is
  generated on demand, off the tick thread.

| World | Before (`plank-pregen-radius` 32: 4225 noise chunks with structures and light) | Now (default) |
|---|---|---|
| Normal, structures on | 185 s to `Done` | 6.8 s to `Done` (spawn search 6.3 s; two runs: 6.787 s, 6.791 s) |
| Superflat | — | 0.29 s to `Done` (spawn search 32 ms) |

- The log follows vanilla's stages: `Selecting global world spawn...`, `Loading 0 persistent
  chunks...`, `Time elapsed: N ms`, then `Done`. With an explicit radius, pregeneration runs
  between the last two and prints `Preparing spawn area: N%`.
- A bot joining 3 s or 10 s after `Done` received its first 300 chunks in about 24 s, all
  generated on demand. A bot joining at once was kicked for floating; since M12 (SP) the join
  waits in configuration until the chunks around the spawn exist, as vanilla's
  `PrepareSpawnTask` does (see [known differences](known-differences.md), "Spawn chunks before
  a join").

## 2026-11-29 — M11a mobs (`plank-game/examples/mobs_bench.rs`)

- Machine: a Linux test machine (6 cores), shared with other builds; rustc 1.100.0.
- Command: `cargo run --release -p plank-game --example mobs_bench` (release: `lto = "thin"`).
  One thread. Each scenario: a fresh `MemoryWorld` (200 × 200 stone floor, about 4 % of the
  columns two-block pillars), 25 creative players on a 40-block grid so that every mob stays
  active and within 32 blocks of a player (the worst case: no inactive ticks), seeded randoms;
  100 warm-up ticks, then 400 timed whole ticks of `MemoryWorld::step`.
- Wanderers cycle through the six species (cow, chicken, zombie, skeleton, husk, armadillo) and
  run their own goals and brains. Pathers are 200 extra zombies sent to a random point 12 to 24
  blocks away whenever their navigation is done (536 searches in 400 ticks, 1 failed); the
  searches run inside the timed tick.

Before and after the M11a performance pass (same node, same command; the node was shared with
other jobs during the second run, load average about 3 on 6 cores):

| Scenario | Mean | Median | p90 | Max |
|---|---|---|---|---|
| `empty`, before | 0.19 ms | 0.17 ms | 0.19 ms | 3.3 ms |
| `wander_2000`, before | 127.1 ms | 131.7 ms | 160.0 ms | 197.9 ms |
| `wander_2000_path_200`, before | 153.0 ms | 153.8 ms | 188.3 ms | 214.5 ms |
| `empty`, after | 0.06 ms | 0.06 ms | 0.08 ms | 0.12 ms |
| `wander_2000`, after | 29.6 ms | 29.1 ms | 33.8 ms | 38.4 ms |
| `wander_2000_path_200`, after | 34.0 ms | 33.3 ms | 38.7 ms | 44.8 ms |

The pass changes no behaviour (every trace digest, path golden and suite is unchanged, and so
are the bench's own counts: 536 searches, 1 failed). What it removed, in order of gain:

- entity lookups: the store keeps boxed records in an Fx hash map (an id set gives the
  ascending iteration order), the spatial index, the activation range and the memory world
  use Fx hash maps, and queries visit the index without building candidate lists;
- string work on hot paths: the mob snapshot formatted its eye height as a string on every
  call, sound and attribute ids came from linear searches by name, tags from string searches,
  the player supplier and class tests from name lookups; all are now cached or tables;
- typed entity scans: store slots keep the type id, and the index counts the entity kinds of
  each chunk, so a nearest-target or avoid scan skips chunks and records of other types
  (Moonrise's per-class lists);
- block reads: a dense state-to-block table, `BlockWorld::for_each_state` (each chunk looked up
  once per box, the section read directly) for collisions, the supporting block, the fluid
  scan's first pass and the turtle-egg search, and shift-only bit storage reads;
- per-tick copies and scans: no base clone per move, a hash set for the tick-list membership
  test, and Paper's activation range walked per entity with a stop at the first activating
  player.

**The target (25 ms) is still missed, by about 35 %.** A fully active wandering mob now costs
about 15 µs per tick. The profile is flat and memory bound: block reads for collisions and the
supporting block (about 20 %, two scans of 50 to 80 blocks per mob and tick), pushing (about
10 %: every record near the mob is read for its box), goal scans and sensors, and the living
rules. The next steps are structural: keeping the entity boxes beside the index (every
position change would have to notify the store), and a struct-of-arrays layout for the hot
entity fields (ADR 0003).

## 2026-12-01 — M11a server benchmark (`worldlab bench`, scenario `mobs-2200`)

- Scenario `crates/plank-worldlab/scenarios/bench/mobs.txt`: one noise-terrain world generated and
  populated once by Paper (2,000 wanderers of the six M11a species, 200 tempted cows and
  chickens), copied fresh for every run of both servers; 25 scripted bots walking on a 5 × 5
  grid; view distance 8, simulation distance 6; 120 s warm-up, then 36 samples of vanilla's
  100-tick MSPT (`/tick query`). Paper 26.3 runs in a throwaway container; Plank is the release
  `plank` binary (`lto = "thin"`).
- Machines: a 12-thread laptop and a 6-vCPU virtual server, both Linux. Crossed schedule: each
  round runs Plank on one machine and Paper on the other at the same time, then swaps; three
  rounds of each, so every server ran three times on each machine.

First measurements found Plank at about 1 TPS (981 ms on the laptop, 1,396 ms on the server)
while the in-memory example does the same mob work in about 34 ms. A profile of the server
under the benchmark showed 82 % of the tick in rebuilding the disk form (NBT) of every stored
entity: the game loop refreshed it after the entity phase and after each player's living tick,
26 full encodes of 2,200 records per tick. Mob AI was about 3 % of the tick. Two changes
removed it without changing behaviour: the refresh is skipped while the entity store's records
are unchanged (a stamp bumped by every add, mutable borrow and removal), and the map is built
only when the chunk manager next saves entities (debug builds keep the eager map and assert
that both agree at every save). One server run: 1,464 ms, then 179 ms, then 70 ms.

After both changes (MSPT in ms, mean of the three runs of each server on each machine):

| Machine | Paper mean | Paper p95 | Plank mean | Plank p95 | Plank / Paper (mean, p95) |
|---|---|---|---|---|---|
| 12-thread laptop | 37.1 | 47.7 | 40.2 | 50.0 | 1.08, 1.05 |
| 6-vCPU server | 75.5 | 94.8 | 75.7 | 95.5 | 1.00, 1.01 |

On the laptop both servers hold 20 TPS; on the server both run at about 12.5 to 13 TPS. Plank
used 114 to 128 % CPU and about 450 MiB RSS; Paper 159 to 181 % CPU and about 2.5 GiB. Every
run kept all 2,200 mobs and no bot was corrected. Plank's tick is now mostly the mob tick
(about half: travel and collisions, goal selection, pathfinding), then entity tracking; the
next gains are the ones listed for the in-memory benchmark above.

## 2026-12-03/04 UTC — M11b server baseline (`mobs-2200`)

- Plank `a2f5c4d`, rustc 1.100.0, locked release build with thin LTO.
  Paper 26.3 build 259, Temurin 25.0.5+8, scenario heap 2 GiB, harness AOT
  cache disabled. The JVM command-line capture did not produce usable data;
  the full effective flag list was not verified.
- Same Paper-generated fixture as M11a, copied fresh, with 2,200 mobs,
  25 bots, view/simulation distances 8/6 and a 120 s warm-up. All six runs
  completed 36 measurement windows. One shared 6-vCPU Linux
  VM, three alternating Plank/Paper pairs, always starting with Plank.
  The second host was unavailable. The sampled one-minute host load ranged
  from 1.55 to 7.80 over all six runs.

| Server | Mean MSPT (run SD) | p95 MSPT | p99 MSPT | TPS | CPU | RSS |
|---|---:|---:|---:|---:|---:|---:|
| Paper | 61.60 ± 2.32 | 82.05 | 98.27 | 15.79 | 190% | 2,549 MiB |
| Plank | 68.59 ± 1.14 | 87.93 | 102.45 | 13.85 | 125% | 446 MiB |

The reported percentiles are averages of 100-tick window percentiles,
not percentiles pooled across all ticks. On this host Plank took 11.3%
longer per tick on average and 7.2% longer at p95, but used 5.7× less
resident memory. Plank was behind Paper on mean and p95 in each pair.

No bot corrections were recorded. Activity estimated by the harness was
95.9–96.8% for Plank and 95.8–96.5% for Paper. Plank saved 2,200 mobs in
each run. Paper saved 2,199 in two runs (one missing mob per run, also
seen in the live count), and 2,200 in the third. For the pair with no mob
loss, Plank was at 69.34 ms mean and 90.03 ms p95 versus Paper at 59.02
and 78.91 ms. Plank's live mob count was unavailable in the harness; its
counts are from the final save.

This is a single-host baseline, not a crossed result or a direct comparison
to the historical M11a timings on other hardware.

### Damage-credit candidate: first matched block

One shared 6-vCPU Linux host, `mobs-2200`, fresh copies of the same fixture.
Run order: base (`a2f5c4d`), damage-credit candidate, Paper 26.3 build 259.
The candidate replaces the full entity scan at each drain with a pending-ID
set. All three runs completed 36 windows and had zero bot corrections.

| Variant | Mean MSPT | p95 MSPT | p99 MSPT | TPS | RSS | Final mobs |
|---|---:|---:|---:|---:|---:|---:|
| Plank base | 75.57 | 97.79 | 113.73 | 12.54 | 446 MiB | 2,199 |
| Plank candidate | 67.59 | 89.32 | 104.69 | 14.04 | 447 MiB | 2,198 |
| Paper | 70.31 | 96.53 | 115.18 | 13.82 | 2,566 MiB | 2,200 |

The candidate was 10.6% lower in mean MSPT and 8.7% lower in p95 than
the base in this block. It was also lower than Paper in both metrics.
This is diagnostic, not a win: run order was fixed, the final mob counts
differed, and the baseline run's sampled one-minute load peaked at 8.00 vs
3.48 for the candidate and 4.41 for Paper. The historical three-run base
average (68.59 ms) also makes this block's 75.57 ms baseline unusually slow
for this host. The Paper JVM command-line capture was empty. Repeat on
isolated workers before attributing the observed margin to the patch.

### Damage-credit candidate: isolated block

One fresh, isolated 6-vCPU/16-GiB Linux worker, same fixture and order
(base, candidate, Paper). Paper 26.3 build 259 with Temurin 25.0.5.1+2.
All three reached 20 TPS, finished with 2,200 mobs, and had zero bot
corrections. The job took 20m 46s including both builds and reference
startup, excluding worker provisioning. The result was recovered from
stdout; the service returned no artifact archive, so per-window JSON
and JVM flags could not be checked.

| Variant | Mean MSPT | p95 MSPT | p99 MSPT | CPU | RSS |
|---|---:|---:|---:|---:|---:|
| Plank base | 36.76 | 45.85 | 53.05 | 99% | 446 MiB |
| Plank candidate | 34.77 | 43.74 | 50.26 | 95% | 445 MiB |
| Paper | 34.93 | 43.41 | 49.07 | 148% | 2,499 MiB |

The candidate reduced Plank's mean MSPT by 5.4% and p95 by 4.6%.
Against Paper it was 0.5% lower in mean MSPT, 0.8% higher at p95 and
2.4% higher at p99. Mean and p95 are within the proposed matching band
for this block; a single isolated block cannot establish repeatable
parity.

The rotated block (candidate, Paper, base) finished on a second isolated
worker in 20m 48s, including builds. All three variants again reached
20 TPS, saved 2,200 mobs, and recorded zero bot corrections. The service
returned stdout but no artifact archive.

| Variant | Mean MSPT | p95 MSPT | p99 MSPT | CPU | RSS |
|---|---:|---:|---:|---:|---:|
| Plank base | 37.41 | 46.68 | 54.14 | 101% | 445 MiB |
| Plank candidate | 35.59 | 46.38 | 52.34 | 97% | 447 MiB |
| Paper | 35.34 | 44.48 | 51.44 | 150% | 2,509 MiB |

The candidate improved mean MSPT by 4.9% and p95 by 0.6% over baseline
in the rotated block. Versus Paper, it was 0.7% slower on mean and 4.3%
slower at p95. Across both isolated runs the mean was within ±2% of
Paper, but p95 was not consistently within that band, and p99 was higher
in both. This is a repeatable improvement over baseline in mean MSPT,
not a demonstrated match on tail latency.

## 2026-12-04 — Block-row traversal candidate (`mobs-2200`)

Base `6afbe9f` includes the damage-credit fix. The candidate selects the
chunk section once per contiguous X run, not once per block. Each
variant ran on both a 12-thread laptop and a 6-vCPU Linux node, with
Paper 26.3 build 259 as the control. Both crosses used the same verified
world, runner per host, 25 bots, 120 s warm-up and 36 windows. No bot
corrections occurred. Each table row is one run, not a repeat average.

| Host | Variant | Mean MSPT | p95 MSPT | p99 MSPT | Final mobs |
|---|---|---:|---:|---:|---:|
| Laptop | Plank base | 40.41 | 49.14 | 54.74 | 2,200 |
| Laptop | Plank candidate | 39.61 | 48.96 | 54.11 | 2,199 |
| Laptop | Paper during base cross | 34.07 | 43.81 | 51.57 | 2,199 |
| Laptop | Paper during candidate cross | 34.07 | 45.19 | 52.61 | 2,199 |
| 6-vCPU node | Plank base | 72.35 | 89.59 | 101.46 | 2,200 |
| 6-vCPU node | Plank candidate | 71.72 | 90.17 | 103.08 | 2,200 |
| 6-vCPU node | Paper during base cross | 71.55 | 91.23 | 104.40 | 2,198 |
| 6-vCPU node | Paper during candidate cross | 73.25 | 94.85 | 106.71 | 2,200 |

Mean MSPT fell 2.0% on the laptop and 0.9% on the node. The tail did
not improve consistently: p95 fell 0.4% on the laptop and rose 0.6%
on the node; p99 fell 1.2% and rose 1.6%, respectively. The observed
mean gain does not clear the acceptance gate: in two earlier base
runs the means ranged from 40.41 to 40.71 ms on the laptop and 72.35
to 74.93 ms on the node, and the runs were not interleaved with the
candidate. The node's Paper control also moved by 1.70 ms between
crosses. The candidate is promising for average cost but not established
as a slow-tick improvement or as faster than Paper across both hosts.

### Interleaved Plank-only follow-up

Two additional pairs per host with frozen binaries, the verified fixture
and the same runner, reversing the order of base and candidate between
pairs. No bot corrections; each variant saved 2,199 or 2,200 mobs.

| Host | Base mean / p95 / p99 | Candidate mean / p95 / p99 |
|---|---|---|
| Laptop | 40.45 / 50.07 / 55.99 | 39.18 / 48.88 / 54.14 |
| 6-vCPU node | 72.89 / 91.98 / 104.00 | 70.64 / 89.24 / 104.08 |

The candidate improved mean and p95 in each of the four interleaved
pairs: by 3.2% and 2.4%, respectively, on the laptop, and by 3.1% and
3.0% on the node (averages of each host's two pairs). Node p99 was
mixed and effectively unchanged on average. This supports keeping the
patch as an improvement over Plank base, not claiming a win over
Paper; no Paper runs were included in this follow-up.

## 2026-12-04 — Chunk generation (`worldlab chunkgen`), partial

Two identical 6-vCPU cloud VMs, fresh world each run, the same seed (1234567), Paper 26.3-259 with a 6 GB heap
(Moonrise reported one worker thread), Plank release. Three repetitions per workload; only the first round of the
crossed schedule finished. Times are wall-clock seconds until every chunk of the workload was generated to FULL.

| Workload | Paper | Plank | Paper / Plank |
|---|---|---|---|
| Pregenerate radius 16 (1,089 chunks) | 20.0-21.3 s | 25.9 s | 0.77-0.82 |
| Pregenerate radius 32 (4,225 chunks) | 66.0 s | 161.0 s | 0.41 |
| Player joins at spawn, radius 16 | 28.7-30.1 s | 32.9-33.8 s | 0.85-0.92 |
| Player joins far away, radius 16 | 30.0-31.4 s | 28.4-28.6 s | 1.06-1.10 |
| Player joins at spawn, radius 32 | 63.0 s | 390.6 s (901 CPU-s vs 113) | 0.16 |

Findings:
- Plank is close to Paper on small areas but scales badly. At radius 32 it is 2.4x slower when pregenerating and 6x
  slower when a player drives generation, burning about 8x the CPU. That points to per-chunk work that grows with
  the number of loaded or pending chunks (scheduling, neighbourhood or ticket bookkeeping) rather than slow noise
  itself.
- In the player-driven runs Plank sent 1,024-1,057 chunks against Paper's 1,169, so those rows are not fully
  like-for-like yet. Check the view-distance send set.
- Follow-up: profile the radius-32 player case, fix the superlinear path, then rerun the full crossed schedule
  (both orders, three repetitions).

## 2026-12-06 — Terrain cache sized from the view distance (`worldlab chunkgen view`)

A diagnostic of the radius-32 cliff counted 8.0 terrain builds per requested chunk at r32
and 5.8 at r24 with the old 1,024-chunk FIFO terrain cache: generation rings moving outwards
reread the terrain of the rings behind them after it had been dropped. The cache now keeps
the terrain window of the generated square, (2 × (radius + 3) + 1)² chunks, from 1,024
(view 10 or less) up to 5,041 (view 32). Generated chunks are the same at any size.

One 6-vCPU Linux VM, a fresh world per run (seed 1234567, structures on), one client joining
at the spawn with the server's view distance equal to the client's. Times are seconds until
the stream ended; RSS is the server's peak.

| View | Variant | Runs | Seconds | CPU s | Peak RSS |
|---|---|---:|---:|---:|---:|
| 10 | 1,024 FIFO | 2 | 13.7–14.3 | 36.0–36.1 | 226 MiB |
| 10 | 4,096 FIFO | 2 | 13.6–14.0 | 35.9–36.5 | 226 MiB |
| 10 | view-sized (1,024) | 2 | 13.4 | 35.8 | 224–226 MiB |
| 32 | 1,024 FIFO | 1 | 437.0 | 982 | 458 MiB |
| 32 | 4,096 FIFO | 2 | 71.1–71.2 | 199 | 540 MiB |
| 32 | view-sized (5,041) | 2 | 70.3–72.9 | 199–200 | 565–567 MiB |

Every run sent the same chunks (473 at view 10, 3,725 at view 32), all saved at FULL. At
view 32 the sized cache is 6.1× faster than the old one for about 108 MiB more, and matches
a fixed 4,096-chunk cache; unlike that one, a server with a view of 10 or less never holds
more than the old 1,024 terrain chunks, however far its players explore.

## 2026-12-06 — Integrated optimizations at equal thread budgets (`mobs-2200`, `worldlab chunkgen`)

Code under test: the integrated optimization branch (damage credit without a store scan, one
section lookup per block row, autosave encoding only due chunks, the view-sized terrain
cache). Baseline: the M11b merge it is based on. Control: Paper 26.3 build 259 (Temurin
25.0.5).

Method:
- 21 fresh, isolated 6-vCPU / 16 GiB cloud VMs (AMD EPYC, 3 cores with 2 SMT threads each),
  one complete block per VM, never two servers at once. Load average at job start was at
  most 0.5 on every VM.
- Release binaries built once and shipped, so every VM ran the same files.
- Each block runs every variant once, in an order rotated between blocks. Ratios are taken
  inside a block and reported as median [min–max] over 3 blocks.
- Equal thread budgets: the server is pinned to the same logical CPUs on every run (2 = one
  core, both SMT threads; 4 = two cores). Plank goes through `taskset`, Paper's container
  through `--cpuset-cpus`. The bench client runs on the remaining core.
- CPU ms per tick is the process CPU over the measured window divided by the ticks run. CPU
  ms per chunk is the server CPU over the measured generation divided by the chunks counted.

### Mobs (`mobs-2200`: canonical fixture, 120 s warm-up, 36 windows of 100 ticks)

Every run held 20 TPS except Paper on 2 CPUs (19.7–19.9). 0–3 of the 2,200 mobs were missing
at the end of a run, for both servers.

| CPUs | Variant | MSPT mean | p50 | p95 | p99 | CPU ms/tick | RSS |
|---|---|---:|---:|---:|---:|---:|---:|
| 2 | baseline | 34.89 | 33.22 | 44.09 | 50.66 | 43.7 | 445 MiB |
| 2 | integrated | 33.51 | 31.97 | 42.89 | 48.74 | 42.2 | 442 MiB |
| 2 | Paper | 40.69 | 37.56 | 56.58 | 77.88 | 72.0 | 2,387 MiB |
| 4 | baseline | 35.67 | 33.91 | 45.71 | 51.59 | 48.1 | 445 MiB |
| 4 | integrated | 34.20 | 33.05 | 42.21 | 48.69 | 46.5 | 442 MiB |
| 4 | Paper | 33.28 | 31.67 | 41.89 | 49.36 | 69.3 | 2,491 MiB |

The table shows medians over 3 blocks. Absolute times differ by up to 14% between VMs, so
compare the ratios inside each block:

| CPUs | Ratio | Mean | p95 | p99 | CPU/tick |
|---|---|---|---|---|---|
| 2 | integrated / Paper | 0.845 [0.792–0.854] | 0.834 [0.694–0.865] | 0.688 [0.609–0.706] | 0.624 [0.568–0.639] |
| 2 | integrated / baseline | 0.936 [0.933–0.960] | 0.973 [0.968–0.977] | 0.963 [0.936–0.982] | 0.945 [0.945–0.966] |
| 4 | integrated / Paper | 1.028 [1.027–1.028] | 1.039 [0.991–1.088] | 0.960 [0.953–1.022] | 0.680 [0.672–0.682] |
| 4 | integrated / baseline | 0.959 [0.946–0.974] | 0.943 [0.923–0.982] | 0.944 [0.914–0.959] | 0.968 [0.958–0.985] |

The A/A noise is 0.993–1.018 on the mean and 0.988–1.001 on p95 (strict against strict,
below).
- The integrated build beats the baseline by 4–6% on mean, p95 and p99 in every block at
  both budgets, outside that noise.
- On 2 CPUs Plank is 15% faster than Paper on mean and 31% on p99. Paper's JVM runs its
  garbage collector and helper threads on the same two CPUs.
- On 4 CPUs Plank is 2.8% slower on mean, in all three blocks. It is even on p95 and 4%
  faster on p99.
- Plank uses 32–38% less CPU per tick and about 5.5× less memory at both budgets.

### Execution profiles (same scenario, 4 CPUs, 3 blocks)

| Ratio to strict | Mean | p95 | p99 | CPU/tick |
|---|---|---|---|---|
| strict (A/A) | 1.000 [0.993–1.018] | 0.994 [0.988–1.001] | 0.992 [0.990–0.996] | 1.001 [0.997–1.016] |
| adaptive | 1.028 [0.996–1.029] | 1.044 [0.960–1.062] | 1.046 [0.979–1.069] | 1.023 [0.997–1.028] |
| trusted | 1.010 [0.999–1.032] | 1.003 [0.970–1.009] | 1.037 [0.999–1.037] | 1.010 [1.001–1.030] |

Neither profile is faster than strict. Adaptive was about 3% slower in two of three blocks.
Trusted runs the same checks as strict, and its result is within noise.

### Chunk generation (`worldlab chunkgen`, 4 CPUs, fresh world, seed 1234567)

Both servers run with equal generation workers: Plank's generation pool (or pregeneration
threads) and Paper's `chunk-system.worker-threads`, at 1 and 4. Plank's count was set
through a benchmark-only environment override, applied identically to both Plank builds.
Paper's default on 4 CPUs is 1 worker (its log says so), so the default rows equal the
1-worker rows.

| Workload | Workers | Baseline | Integrated | Paper | Integrated / Paper time | Integrated / Paper CPU per chunk | Integrated / baseline time |
|---|---:|---:|---:|---:|---|---|---|
| spawn r16 | 1 | 63.5 s | 61.0 s | 30.7 s | 1.98 [1.94–1.99] | 1.06 [1.05–1.07] | 0.96 [0.95–0.97] |
| spawn r16 | 4 | 30.6 s | 30.3 s | 19.2 s | 1.60 [1.49–1.73] | 1.24 [1.22–1.36] | 0.99 [0.76–1.09] |
| spawn r32 | 1 | 1,138 s | 167 s | 67.0 s | 2.52 [2.47–2.53] | 1.57 [1.54–1.59] | 0.147 [0.146–0.149] |
| spawn r32 | 4 | 325 s | 79.0 s | 37.1 s | 2.11 [2.10–2.15] | 1.76 [1.75–1.80] | 0.243 [0.203–0.250] |
| bulk r32 | 1 | 262 s | 195 s | 69.0 s | 2.84 [2.82–2.86] | 1.98 [1.97–1.98] | 0.744 [0.744–0.754] |
| bulk r32 | 4 | 181 s | 82.4 s | 35.3 s | 2.30 [2.30–2.35] | 1.96 [1.93–1.97] | 0.458 [0.446–0.459] |

With 4 workers, the integrated build against Paper's default is at 0.99 (spawn r16), 1.17
(spawn r32) and 1.21 (bulk r32) of Paper's time, while using 1.6–2.8× its CPU per chunk.

Like-for-like notes:
- At view 32 all three servers sent the same 3,725 chunks in every block.
- At view 16 the sets differ: Plank sends 1,057 chunks and Paper 1,169, so the r16 rows are
  not like-for-like.
- In the view runs Paper also brings more chunks to FULL beyond the sent set (2,686–3,008 against
  1,192–1,612 at r16; 4,761 against 3,773–4,278 at r32), so it does more work per sent chunk.
- In bulk runs Plank's pregeneration stores its 4,225 chunks at `light` status, and Chunky
  leaves them at `full` on Paper.
- Plank's bulk CPU time comes from a sampler bracketed by the pregeneration log lines.
- Peak RSS is 0.3–0.6 GiB for Plank against 6.8 GiB for Paper, but Paper runs with a fixed,
  pre-touched 6 GiB heap.

Findings:
- The view-sized terrain cache removes the radius-32 cliff: 6.8× faster than the baseline
  with one worker and 4.1× with four. The pregeneration path gains 1.3–2.2×.
- Generation is still Plank's main gap. At equal workers Plank needs 1.6–2.8× Paper's wall
  time and 1.06–2.0× its CPU per chunk. Plank's per-chunk CPU also grows with the worker
  count (bulk: 47 → 65 ms per chunk from 1 to 4 workers, Paper 24 → 33), which points to
  contention.
- With one worker on spawn r32, Plank uses about 1.1 cores and Paper about 1.8: Paper
  overlaps other work with its worker.

## 2026-12-07 — Chunk generation pipeline (`worldlab chunkgen`)

Code under test: six changes to chunk generation on top of the integrated build of the previous
section ("start" below). Control: Paper 26.3 build 259. Generated chunks are unchanged (see
Exactness).

### Profile of the start build

`perf` on a release build with symbols, on an otherwise idle 6-core host, the server pinned to
4 CPUs, pregeneration r32 and a player joining at spawn at view 32, with 1 and 4 workers. A
diagnostic-only build of the first change (not committed) timed the waits of the generation
workers.

- **CPU per chunk, not locks, dominated.** With one worker, 70-76% of the CPU went to building
  terrain chunks, and about a third of all CPU to the biome climate: the six climate outputs
  were sampled point by point, without caches, at every one of a chunk's 1,536 quart cells, and
  twice per chunk (the terrain chunk and the surface's stored-biome grid), although all of them
  but the Y gradient of `depth` do not depend on Y. The point Perlin samplers (18.5% and 8%
  self time) were almost entirely this. Next came the surface pass's biome zoom (7%), heightmap
  updates per block that each pass discarded when it primed the heightmaps again (3%), and
  rescans of each column's height (2.5%). Decoration was 13%.
- **The earlier suspects were small.** Rebuilds of finished chunks after they left the cache
  took 0.2% (the view-sized terrain cache removed them), light 1.2%, compression 0.5%, chunk
  clones 0.3%. Moving light, storage or compression off the generation worker would gain
  little.
- **Workers waited for their turn.** The server's pool runs each level's decoration in request
  order. On spawn r32 with 4 workers, the workers spent 82 s waiting for their turn against
  32 s in the ordered part and 237 s preparing: one slow preparation stalled every worker
  behind it. Waits for a terrain chunk another worker was building took 3.7 s.
- **Pregeneration decorated one request at a time.** With 4 threads the decoration lock was
  held for 39 s of an 88 s run, and threads waited 23 s for it.
- **The per-chunk CPU growth with workers is mostly SMT.** The benchmark VMs' 4 CPUs are two
  cores with two threads each, and Paper's CPU per chunk grows too (bulk: 24 → 33 ms from 1 to
  4 workers).
- **Paper's "1 worker" is not one busy thread.** With `worker-threads: 1` Paper's process uses
  1.5-1.8 cores, Plank's 1.0-1.2 with one generation worker.

### Changes, each measured alone

The changes were measured in three batches. Each block ran three consecutive builds (so two
changes, each against the build before it) and Paper, one after another, in an order rotated
between blocks, with 3 blocks per batch on fresh isolated 6-vCPU VMs (same setup as the previous
section: server pinned to 4 CPUs, client on the remaining core, seed 1234567, a fresh world per
run, equal workers through the benchmark-only override). Ratios are the build with the change
over the build before it, median [min-max] over 3 blocks, time / CPU per chunk.

| Change | spawn r32, 1 worker | spawn r32, 4 workers | bulk r32, 1 worker | bulk r32, 4 workers |
|---|---|---|---|---|
| Climate parts that do not depend on Y sampled once per column | 0.597 [0.595-0.598] / 0.618 | 0.632 [0.619-0.640] / 0.624 | 0.631 [0.630-0.632] / 0.637 | 0.659 [0.658-0.661] / 0.626 |
| Zoom cell jitter hashed once per surface column | 0.978 [0.977-0.984] / 0.978 | 0.974 [0.953-0.978] / 0.989 | 0.980 [0.978-0.983] / 0.980 | 0.991 [0.985-0.997] / 0.982 |
| Terrain passes write blocks without per-block heightmap updates; column heights skip air sections | 0.900 [0.881-0.910] / 0.904 | 0.891 [0.885-0.896] / 0.868 | 0.901 [0.899-0.903] / 0.905 | 0.890 [0.890-0.911] / 0.881 |
| Workers prepare ahead instead of waiting for their turn | 0.985 [0.982-0.992] / 0.988 | 0.887 [0.878-0.903] / 1.082 | 1.000 [0.996-1.000] / 0.997 | 0.993 [0.989-0.995] / 0.994 |
| Pregeneration decorates requests in separate 7×7 areas at the same time | 0.999 [0.999-1.004] / 0.997 | 1.001 [0.990-1.004] / 1.001 | 0.993 [0.993-1.001] / 0.992 | 0.897 [0.894-0.904] / 1.055 |
| Fx hashing for decoration windows and position-keyed state; array-backed column zoom | 0.912 [0.907-0.918] / 0.919 | 0.933 [0.921-0.935] / 0.929 | 0.901 [0.901-0.922] / 0.903 | 0.921 [0.917-0.922] / 0.910 |

Changes that do not touch a path measure the noise: the turn order does not affect
pregeneration (bulk 0.994-1.000), and the area claims do not affect the server's pool, which
already runs one ordered part at a time per level (spawn 0.990-1.008).

### Result against Paper

The start build, the final build and Paper in the same blocks (3 blocks, medians; ratios
median [min-max] per block). For spawn r16 the client asks Plank for view 17 and Paper for
view 16, so both send the same 1,169 chunks (see below); at r32 all servers send the same
3,725 chunks.

| Workload | Workers | Start | Final | Paper | Final / Paper time | Final / Paper CPU per chunk | Final / start time |
|---|---:|---:|---:|---:|---|---|---|
| spawn r16 | 1 | 69.8 s | 33.9 s | 30.9 s | 1.081 [1.078-1.097] | 0.587 [0.583-0.592] | 0.485 [0.485-0.488] |
| spawn r16 | 4 | 34.1 s | 15.3 s | 19.9 s | 0.765 [0.760-0.775] | 0.772 [0.771-0.792] | 0.451 [0.427-0.465] |
| spawn r32 | 1 | 168.1 s | 79.8 s | 67.4 s | 1.188 [1.184-1.194] | 0.786 [0.782-0.799] | 0.475 [0.474-0.475] |
| spawn r32 | 4 | 77.3 s | 34.8 s | 37.6 s | 0.930 [0.923-0.937] | 0.969 [0.959-0.970] | 0.448 [0.443-0.456] |
| bulk r32 | 1 | 196.0 s | 98.2 s | 68.7 s | 1.431 [1.423-1.449] | 1.003 [0.983-1.017] | 0.501 [0.500-0.504] |
| bulk r32 | 4 | 82.4 s | 39.6 s | 35.8 s | 1.105 [1.104-1.106] | 1.002 [0.998-1.008] | 0.480 [0.480-0.481] |

- The final build generates 2.0-2.3× faster than the start build in every workload, with about
  half the CPU per chunk (0.50-0.64).
- With 4 workers Plank is now faster than Paper when a player joins: 23% at r16 and 7% at r32,
  in every block. Pregeneration with 4 workers is 10% slower.
- With 1 worker Plank is 8-43% slower in wall time while its CPU per chunk is at most Paper's
  (0.59-1.00): Paper's process uses 1.5-1.8 cores at `worker-threads: 1`, Plank's 1.0-1.2.
- CPU per chunk in the spawn rows counts the sent chunks; Paper also brings more chunks to FULL
  beyond the sent set.

### Like-for-like notes

- **The r16 send-set difference is Paper's, not a Plank bug.** Paper's
  `chunks.auto-config-send-distance` (on by default) sends the client's view distance plus one,
  capped at the server's view distance; vanilla and Plank send the client's view distance. With
  a client asking for 16 on a view-32 server, Paper sends 1,169 chunks and Plank 1,057; with
  the client asking Plank for 17, the two sets are identical in every run. Plank keeps the
  vanilla behaviour.
- Plank stores pregenerated chunks at `light` (the creature pass runs on first load), Chunky
  leaves Paper's at `full`. In view runs Paper brings more chunks to FULL beyond the sent set.
- Plank's bulk CPU comes from a 0.5 s sampler between the pregeneration log lines; view-run CPU
  is the process CPU over the measured window.

### Exactness

No change alters what is generated:
- The climate memo caches only `SliceY` samplers (the compiler slices away Y from every
  sub-function that does not depend on it), and a test compares the column sampler with the
  point sampler bit for bit for every built-in noise setting. The biome searches run in the
  same order, so the previous-result tie rule sees the same history.
- The zoom and column-height helpers are checked against the code they replace; the heightmap
  change only drops updates that the end-of-pass prime overwrote.
- The ordered part of the server's pool still runs one request at a time, in request order.
  The area claims let only requests whose 7×7 areas do not overlap decorate together; one
  thread alone performs the same steps in the same order as before.
- Gates on the final tree: the `plank-worldgen`, `plank-app`, `plank-game` and `plank-world`
  release suites (the M12 worldgen and structure-entity goldens against the official server,
  the vanilla biome-cell hashes, the M11b chunk-generation creature digest, the chunk
  manager tests), the ignored oracle goldens (`every_spawn_matches_the_jar`, the mansion
  blocks), and the world-lab terrain comparison against Paper (`worldlab run --type normal
  --structures --radius 4`), which reports the same EQUAL verdict and identical statistics for
  the start and the final build.

### What remains

- With one worker Plank is still behind on wall time (1.08-1.43× Paper) while using at most
  Paper's CPU per chunk: Paper's single worker is helped by other threads. Plank keeps its default thread
  budget; more parallelism would have to be opt-in.
- Bulk with 4 workers is about 10% behind. Pregeneration threads take whole region files and
  meet at region borders, where overlapping areas wait.
- The remaining CPU is spread over the noise fill (about 20%), the surface rules (about 30%,
  of which the biome zoom and stored-biome lookups are 9%) and decoration (about 19%, half of it
  ore placement).

## 2026-12-07 — Mob navigation cost (`mobs-2200`)

Code under test: five candidate changes to the path search, each measured on top of the one
before it, starting from the integrated optimization branch above ("baseline"). Control:
Paper 26.3 build 259. No candidate changes a search result:
- the path type cache keeps its slots, mixing function and eviction;
- search limits, tie-breaking, node caps, navigation cadence and random draws are untouched.

The accepted changes pass these checks:
- the walk, swim, fly and amphibious path goldens, node by node;
- the path type and trace digests;
- the in-process mob scenarios;
- the Docker mob differentials against Paper, including the seeded lockstep.

### Where the time goes

Profile of the baseline: a busy 6-core host, server pinned to 4 CPUs, 45 s sampled at 499 Hz
after the warm-up. Per-tick counters come from an instrumented build of the same commit.

- Path search is about 7 % of the server thread on average (`find_path_in`, inclusive).
- In the slowest 1 % of ticks it is 14 % of tick time, and twice as many searches run there
  (89 against 42).
- Per tick: 54 searches and 1,700 node expansions.
- Also per tick: 134,000 raw path type lookups, 79 per expanded node, 8.8 % of them misses.
  67 of the 79 come from the 24-cell neighbour check of walkable cells.
- Inside the search:

  | Part | Share (inclusive) |
  |---|---:|
  | Path type cache | 27 % |
  | Neighbour check | 26 % |
  | Floor level (block read and collision shape) | 15 % |
  | SipHash on the per-search maps | about 9 % |
  | Node arena | 8 % |
- The cache cannot be bypassed. A block written without a client update leaves a stale entry,
  and which entries survive depends on the order of the lookups.
- Memoising raw or static types per search would skip lookups and change that order. So every
  change below keeps each cache lookup and makes the work around it cheaper.

### Candidates

Method: the same as the integrated run above.
- Fresh 6-vCPU / 16 GiB cloud VMs, one block per VM, the server pinned to 4 CPUs.
- Order rotated between blocks; ratios taken inside a block and reported as median [min–max].
- Blocks of four to six variants kept the VM count down.
- A/A noise is about ±1–2 % on the mean, so a change inside it is rejected.

| Change | Blocks | Mean | p95 | p99 | CPU/tick | Verdict |
|---|---:|---|---|---|---|---|
| FxHash for the per-search maps (node arena, mob-sized type, collision, swim and fly memos) | 6 | 0.985 [0.963–1.011] | 0.971 [0.929–1.017] | 0.961 [0.929–1.024] | 0.988 [0.967–1.011] | accepted |
| Path type cache slots side by side, one chunk lookup per miss | 3 | 0.992 [0.988–1.041] | 0.988 [0.986–1.013] | 0.985 [0.975–1.009] | 0.991 [0.989–1.039] | rejected: noise |
| Floor level read once per position and search, memo on each mob's evaluator | 3 | 0.993 [0.925–1.001] | 0.936 [0.924–0.969] | 0.909 [0.903–0.938] | 0.995 [0.934–1.004] | replaced: +20 MiB RSS |
| The same memo kept in the level's node arena | 3 | 0.974 [0.945–0.990] | 0.946 [0.882–0.953] | 0.928 [0.868–0.942] | 0.987 [0.955–0.992] | accepted |
| Open heap and closed list storage reused between searches | 3 | 1.015 [0.980–1.039] | 1.020 [0.969–1.064] | 1.028 [0.994–1.080] | 1.013 [0.984–1.037] | rejected: noise |

Notes on the table:
- The heap reuse also measured 0.992 [0.968–0.995] on the mean in three other blocks, at an
  earlier place in the chain.
- On top of the final build it measured 1.009 [1.003–1.017].
- The per-evaluator floor memo kept its capacity on each of the 2,200 mobs. The arena version
  costs no memory.

### Result: FxHash and the floor memo

Three blocks per budget. Every run held 20 TPS except Paper on 2 CPUs (19.7). 0–2 of the
2,200 mobs were missing at the end of a run, for every server.

| CPUs | Variant | MSPT mean | p50 | p95 | p99 | CPU ms/tick | RSS |
|---|---|---:|---:|---:|---:|---:|---:|
| 2 | baseline | 34.65 | 33.30 | 43.58 | 50.25 | 43.5 | 442 MiB |
| 2 | navigation | 32.51 | 31.55 | 38.59 | 43.24 | 41.2 | 441 MiB |
| 2 | Paper | 40.64 | 38.18 | 58.96 | 79.87 | 70.9 | 2,390 MiB |
| 4 | baseline | 33.35 | 31.94 | 42.47 | 48.05 | 45.5 | 443 MiB |
| 4 | navigation | 31.79 | 30.89 | 37.79 | 41.57 | 43.4 | 443 MiB |
| 4 | Paper | 32.28 | 30.96 | 40.08 | 48.96 | 67.7 | 2,496 MiB |

| CPUs | Ratio | Mean | p95 | p99 | CPU/tick |
|---|---|---|---|---|---|
| 2 | navigation / Paper | 0.812 [0.773–0.827] | 0.665 [0.635–0.746] | 0.569 [0.507–0.613] | 0.590 [0.567–0.600] |
| 2 | navigation / baseline | 0.969 [0.938–0.981] | 0.926 [0.886–0.928] | 0.878 [0.860–0.908] | 0.980 [0.947–0.989] |
| 4 | navigation / Paper | 0.979 [0.968–0.999] | 0.941 [0.909–0.954] | 0.850 [0.814–0.897] | 0.643 [0.642–0.643] |
| 4 | navigation / baseline | 0.953 [0.940–0.972] | 0.890 [0.888–0.906] | 0.872 [0.829–0.890] | 0.967 [0.953–0.981] |

- **4 CPUs, against Paper:** Plank is now faster in all three blocks: 2.1 % on mean, 6 % on p95
  and 15 % on p99. One block is within a tenth of a percent on the mean.
  - The baseline in the same blocks was 3.0 % slower than Paper on mean.
- **Against the baseline:** the two changes take 3–5 % off the mean and 7–13 % off p95 and p99
  at both budgets. Most of the gain is in the slow ticks, where more searches run.
- **2 CPUs, against Paper:** Plank is 19 % faster on mean and 43 % on p99.
- **Same-host profile:** path search fell from 6.8 % to 4.5 % of the server thread. That build
  had both changes, the two rejected ones and the per-evaluator floor memo.
  - What remains is mostly the cache lookups themselves, which the cache's stale-entry
    behaviour requires.

## 2026-12-12 — Chunk CPU profile and three experiments

Code under test: `55839ec7` (branch `perf/chunk-cpu`), seed 1234567, structures on, a fresh
generator per repetition. Machine: a 6-vCPU Linux VM, one job at a time.

Method and its limits:
- An in-process harness (benchmark-only, not committed) generated the terrain of a square of
  chunks through `NoiseChunkGenerator::terrain_chunk`, or the whole generation of a smaller
  square through `decorate_around`. CPU is the process's user plus system time from
  `/proc/self/stat` divided by the chunks generated; "workers" are generation threads over
  disjoint chunk slices.
- This measures the world generator, not the server: scheduling waits, network, compression,
  light-engine passes after decoration and persistence are outside it. The server-level
  `worldlab chunkgen` cells of the measurement contract were therefore not reproduced.
- No Paper cell was measured. The controlled chunkgen job needs a Paper jar, its cache and
  the Chunky plugin as a payload, which the repository does not carry; the reference
  containers available through the Docker profile are a fixed superflat world and a
  persisted normal world capped at view distance 6, so neither is a fresh-world
  like-for-like control. Paper rows remain open.

### Chunk CPU profile

A symbolized release build with stage guards (an `Instant` per guarded call; the shares are
meaningful, absolute times are inflated). Two runs: terrain only at radius 16 (1,089 chunks,
two repetitions) and whole generation at radius 5 (121 chunks, one repetition).

Terrain at radius 16, 1 worker, share of counted CPU:

| Stage | Share |
|---|---|
| Surface rules | 27.8 % |
| Aquifer (upper bound, see below) | 20.4 % |
| Column fill: block writes, post-processing marks | 19.9 % |
| Perlin/smeared-perlin noise volumes | 9.9 % |
| Rest of the density graph (interpolation, splines, lerp, range choice, cache) | 8.5 % |
| Beardifier (structures) | 5.9 % |
| Carvers | 3.6 % |
| Biome fill | 3.0 % |
| Chunk bookkeeping | 0.5 % |
| Prime all heightmaps | 0.2 % |
| Null light | 0.0 % |

Whole generation at radius 5, 1 worker:

| Stage | Share |
|---|---|
| Decoration (features, structures, placement) | 27.9 % |
| Beardifier (structures) | 17.1 % |
| Surface rules | 16.2 % |
| Aquifer (upper bound) | 11.2 % |
| Column fill | 11.0 % |
| Rest of the density graph | 6.3 % |
| Perlin/smeared-perlin noise volumes | 5.4 % |
| Biome fill | 1.8 % |
| Carvers | 1.8 % |
| Heightmaps, null light | 0.1 % |

The aquifer row is not a trustworthy measurement: it guards every block's
`compute_substance` (98,304 calls per chunk), and the measured 46 ns per call is below the
65 ns a calibration guard costs, so the guard overhead is of the same order as the work it
attributes. The true aquifer share is smaller than the row, not larger.

**Density evaluation dominates terrain generation.** Surface rules, the aquifer, the density
graph and its noise together are about 75 % of terrain CPU (surface alone is the largest
single stage), while heightmaps, light bookkeeping and chunk bookkeeping are under 1 %.
Decoration is about a quarter of a whole chunk at this radius, with structures next. The
next phase should compile the density graph and vectorise it over columns.

### Baseline

Terrain, square radius 32 (4,225 chunks), three repetitions, CPU ms per chunk:

| Workers | Rep 1 | Rep 2 | Rep 3 | Median | Spread |
|---|---|---|---|---|---|
| 1 | 15.56 | 14.98 | 15.02 | 15.02 | 3.9 % |
| 4 | 18.38 | 18.33 | 18.62 | 18.38 | 1.6 % |

Four workers use about 22 % more CPU per chunk (SMT contention) but finish in about a third
of the wall time. The spread between repetitions of one build is the noise band used below.

### Experiment 1: reuse per-Y Perlin lattice inputs across X/Z — kept

`GradientNoise::add_to_volume_with` computed the wrapped Y, its lattice floor, the Y
smoothing and the (fudged) relative Y once per sample, although none depends on X or Z. They
are now computed once per volume invocation into a small table. The operations and their
order are unchanged, only where they run.

Paired A/B in one process, alternating old and new on the same VM:

| Workload | Old (CPU ms/chunk) | New | Paired ratios | Median |
|---|---|---|---|---|
| r32 terrain, 1 worker | 14.88, 14.88 | 13.80, 13.75 | 0.927, 0.924 | 0.924 |
| r32 terrain, 4 workers | 18.37, 18.52 | 17.11, 17.34 | 0.931, 0.936 | 0.931 |
| r8 whole generation, 1 worker | 57.79 | 56.06 | 0.970 | 0.970 |

(The first paired rep of a run is colder and is excluded from the medians; the earlier
baseline points already show it.) Every paired rep improved: about 7.6 % less CPU per terrain
chunk at 1 worker, 6.9 % at 4 workers, 3 % for a whole chunk. Beyond the 3.9 / 1.6 % noise.
Allocation count rose by about 220 per chunk (the temporary Y table); allocated bytes were
flat.

### Experiment 2: reuse temporary density storage in `RangeChoice` — dropped

`SamplerContext` leased zeroed buffers from a per-context pool for the `input` and `outside`
volumes of a general `RangeChoice`, returning them afterwards (at most 8 buffers, each at most
4 MiB, so at most 32 MiB transient per worker). Evaluation order, zeroing and range tests were
unchanged.

| Workload | Old (CPU ms/chunk) | New | Paired ratios |
|---|---|---|---|
| r32 terrain, 1 worker | 13.99, 13.92 | 13.91, 13.95 | 0.994, 1.002 |

Allocated bytes fell from 6,352 to 5,356 KiB per chunk (16 %), but CPU did not move beyond
the noise band. No win: dropped.

### Experiment 3: skip overwritten finalization in `build_terrain_chunk` — dropped

The carver and the terrain fill each fill simple light that `build_terrain_chunk` immediately
replaces with null light, and after the carver had primed the four FINAL heightmaps the
pipeline primed all six again. The candidate skipped both simple-light fills and re-primed
only the two world-generation heightmaps.

| Workload | Old (CPU ms/chunk) | New | Paired ratios |
|---|---|---|---|
| r32 terrain, 1 worker | 13.96, 13.99 | 14.02, 14.01 | 1.004, 1.001 |

No change beyond noise. The profile agrees: heightmap priming is 0.2 % and null light 0.0 %.
Dropped.

### Result

One of the three experiments was kept (7.6 / 6.9 % less CPU per terrain chunk at 1 / 4
workers); the pool reuse and the finalization skip were dropped as noise. The final tree
passes the workspace suite (6,898 tests, the worldgen goldens for seeds 0 and 1234567 in all
three dimensions included) and `clippy --workspace --all-targets -D warnings`.

## 2026-12-13 — v1.0 against Paper and vanilla (`mobs-2200`, `worldlab chunkgen`, footprint)

First run with the official vanilla 26.3 server as a third control. Code under test: Plank
`feat/foundation` `99863d9d` plus two benchmark-tooling commits (`bench/v1-vanilla`; the server
crates are unchanged), release build, every setting at its default. Controls: Paper 26.3 build
259 and vanilla 26.3 (`server.jar`, sha1 `33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c`, from the
official version manifest, downloaded for the run and never committed), both on Temurin
25.0.5.1. Plank has no opt-in threading setting in this tree (the integrity profiles of
2026-12-06 were never merged), so there is no threaded Plank row.

Method (the one of "Integrated optimizations at equal thread budgets", with vanilla added):
- 24 fresh, isolated 6-vCPU / 16 GiB cloud VMs (AMD EPYC 9J14, 3 cores with 2 SMT threads
  each, Linux 7.0, Docker 29.1.3), one complete block per VM, never two servers at once.
  Each VM builds the release binaries from the same source and toolchain (rustc 1.100.1)
  right before its runs, outside every measured window, so the first server of a block starts
  right after a compile; the order is rotated between blocks to spread that.
- Equal thread budgets: the server runs on 2 (one core, both SMT threads) or 4 (two cores)
  logical CPUs; the bench client runs on the last core. Plank goes through `taskset`, the
  containers through `--cpuset-cpus`, the host Java processes of the chunk runs through
  `taskset`.
- Ratios are taken inside a block and reported as median [min–max] over 3 blocks. A table cell
  is the median of the three blocks with the range.
- `mobs-2200` and the footprint run Paper and vanilla in the same `itzg/minecraft-server:java25`
  container with the image's JVM defaults and a 2 GiB heap (`MEMORY=2G`; the JVM saw 2 or 4
  GC threads). Vanilla runs the official jar (`TYPE=CUSTOM`, its bundler unpacked once before
  the run). Plank is a host process.
- The chunk runs use the 2026-12-06 setup: host Java with Aikar's flags and a fixed, pre-touched
  6 GiB heap for Paper and vanilla (identical flags), seed 1234567, structures on, view
  distance 32 on the server, a fresh world per run.
- Same properties everywhere (view/simulation distance, seed, difficulty and game rules of the
  scenario, `online-mode=false`, `pause-when-empty-seconds=-1`, compression threshold 256).
  Paper's chunk send/load/generate rate limits are off in the chunk runs, as before.
- Reproduce: `worldlab bench run --server plank|paper|vanilla` (vanilla reads the jar named by
  `PLANK_VANILLA_JAR`), `worldlab bench footprint --server …`, `worldlab chunkgen view …`.

What vanilla lacks, and why that is part of the comparison: no asynchronous chunk system (chunks
generate on its worker pool but load and unload through the main thread), no entity activation
range or per-type tick limits, no Paper configuration, no Moonrise I/O threads. Paper's and
Plank's differences from vanilla come from exactly these.

### Mobs (`mobs-2200`: canonical fixture, 120 s warm-up, 36 windows of 100 ticks)

TPS held at 20 for Plank in every run; Paper held 19.7–19.9 on 2 CPUs and 20 on 4; vanilla did
not hold 20 on either (16.0–16.5 on 2 CPUs, 18.1–18.9 on 4). 0–2 of the 2,200 mobs were missing
at the end of a run on every server. The fixture is a Paper-written world: Paper keeps the
overworld's `world_gen_settings.dat` only under the dimension folder, vanilla refuses a world
without it at the root, so the vanilla runs get a copy of that one file there (the world is
otherwise the same files).

| CPUs | Server | MSPT mean | p50 | p95 | p99 | TPS | CPU ms/tick | RSS |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| 2 | Plank | 34.5 [34.3–36.1] | 33.6 | 40.9 | 45.6 | 20.00 | 43.4 | 451 MiB |
| 2 | Paper | 39.9 [39.0–40.7] | 37.5 | 49.9 | 70.4 | 19.92 | 68.5 | 2,383 MiB |
| 2 | vanilla | 46.3 [45.9–46.7] | 43.5 | 62.8 | 76.6 | 16.33 | 99.9 | 2,027 MiB |
| 4 | Plank | 35.1 [34.1–37.0] | 34.1 | 41.8 | 45.7 | 20.00 | 47.6 | 451 MiB |
| 4 | Paper | 34.3 [32.4–34.9] | 33.0 | 42.6 | 50.8 | 20.00 | 70.5 | 2,491 MiB |
| 4 | vanilla | 43.3 [42.1–43.7] | 40.4 | 58.2 | 82.8 | 18.23 | 99.0 | 2,087 MiB |

| CPUs | Ratio | Mean | p95 | p99 | CPU/tick | RSS |
|---|---|---|---|---|---|---|
| 2 | Plank / Paper | 0.880 [0.848–0.904] | 0.818 [0.684–0.860] | 0.636 [0.576–0.681] | 0.639 [0.616–0.660] | 0.190 |
| 2 | Plank / vanilla | 0.748 [0.746–0.773] | 0.652 [0.651–0.671] | 0.593 [0.590–0.618] | 0.438 [0.434–0.439] | 0.222 |
| 2 | Paper / vanilla | 0.855 [0.850–0.879] | 0.798 [0.780–0.951] | 0.932 [0.907–1.025] | 0.686 [0.666–0.705] | 1.175 |
| 4 | Plank / Paper | 1.051 [1.023–1.059] | 0.981 [0.972–1.005] | 0.901 [0.898–0.919] | 0.686 [0.674–0.689] | 0.182 |
| 4 | Plank / vanilla | 0.809 [0.803–0.854] | 0.734 [0.696–0.751] | 0.567 [0.547–0.639] | 0.486 [0.478–0.504] | 0.216 |
| 4 | Paper / vanilla | 0.785 [0.770–0.806] | 0.747 [0.710–0.755] | 0.617 [0.607–0.711] | 0.709 [0.708–0.731] | 1.194 |

- On 2 CPUs Plank is 12% faster than Paper on mean and 36% on p99, and 25% / 41% faster than
  vanilla. On 4 CPUs Plank is 5% slower than Paper on mean (all three blocks; 2.8% on
  2026-12-06), even on p95 and 10% faster on p99.
- Plank uses 31–36% less CPU per tick than Paper and 51–56% less than vanilla, and a fifth of
  the memory of either (the JVMs run a fixed 2 GiB heap).

### Chunk generation (`worldlab chunkgen view`, fresh world, seed 1234567)

Plank's worker count is its default (1 worker on 2 CPUs, 2 on 4) or 4 through the
benchmark-only `PLANK_BENCH_GEN_WORKERS` override (not in the shipped binary's behaviour
unless set). Paper's default is 1 worker at both budgets (its log says so) or 4 through
`chunk-system.worker-threads`. Vanilla has no such setting. CPU per chunk is the server
process CPU over the stream divided by the chunks the client received.

| CPUs | Workload | Server (workers) | Time | CPU ms/chunk | Chunks sent | FULL on disk |
|---|---|---|---:|---:|---:|---:|
| 2 | spawn r16 | Plank (default) | 29.4 s | 38.4 | 1,057 | 1,403–1,418 |
| 2 | spawn r16 | Plank (4) | 25.0 s | 56.6 | 1,057 | 1,609–1,631 |
| 2 | spawn r16 | Paper (default) | 43.3 s | 72.5 | 1,169 | 2,654–2,686 |
| 2 | spawn r16 | Paper (4) | 37.7 s | 73.1 | 1,169 | 2,641–2,679 |
| 2 | spawn r16 | vanilla | 51.9 s | 97.7 | 1,057 | 1,555–1,622 |
| 2 | spawn r32 | Plank (default) | 77.7 s | 26.6 | 3,725 | 4,247–4,259 |
| 2 | spawn r32 | Plank (4) | 65.9 s | 38.0 | 3,725 | 4,489 |
| 2 | spawn r32 | Paper (default) | 82.7 s | 37.2 | 3,725 | 4,761 |
| 2 | spawn r32 | Paper (4) | 78.4 s | 44.8 | 3,725 | 4,761 |
| 2 | spawn r32 | vanilla | 129.2 s | 54.6 | 3,725 | 4,761 |
| 4 | spawn r16 | Plank (default) | 16.4 s | 44.8 | 1,057 | 1,814–1,916 |
| 4 | spawn r16 | Plank (4) | 13.9 s | 68.0 | 1,057 | 2,066–2,143 |
| 4 | spawn r16 | Paper (default) | 31.6 s | 64.0 | 1,169 | 2,686 |
| 4 | spawn r16 | Paper (4) | 19.9 s | 84.3 | 1,169 | 2,974–3,009 |
| 4 | spawn r16 | vanilla | 24.4 s | 97.6 | 1,057 | 1,849 |
| 4 | spawn r32 | Plank (default) | 39.6 s | 27.3 | 3,725 | 4,489 |
| 4 | spawn r32 | Plank (4) | 33.0 s | 39.2 | 3,725 | 4,489 |
| 4 | spawn r32 | Paper (default) | 67.9 s | 33.2 | 3,725 | 4,761 |
| 4 | spawn r32 | Paper (4) | 38.2 s | 43.2 | 3,725 | 4,761 |
| 4 | spawn r32 | vanilla | 63.2 s | 56.2 | 3,725 | 4,761 |

(Medians over 3 blocks; the per-block ranges are in the raw results. One vanilla r16/r32 run on
4 CPUs took 34.8 s / 73.3 s against 24.3 s / 63.0 s for the other two.)

Time ratios inside a block, median [min–max] (CPU per chunk in the second figure):

| Ratio | r16, 2 CPUs | r32, 2 CPUs | r16, 4 CPUs | r32, 4 CPUs |
|---|---|---|---|---|
| Plank default / Paper default | 0.682 [0.661–0.695]; 0.534 | 0.937 [0.934–0.947]; 0.720 | 0.519 [0.494–0.520]; 0.692 | 0.581 [0.575–0.585]; 0.811 |
| Plank 4 / Paper 4 | 0.663 [0.640–0.675]; 0.775 | 0.840 [0.836–0.858]; 0.849 | 0.700 [0.693–0.709]; 0.804 | 0.873 [0.852–0.875]; 0.911 |
| Plank 4 / Paper default | 0.578; 0.781 | 0.796; 1.023 | 0.437; 1.062 | 0.491; 1.177 |
| Plank default / vanilla | 0.567 [0.499–0.589]; 0.398 | 0.609 [0.573–0.613]; 0.487 | 0.630 [0.482–0.672]; 0.458 | 0.608 [0.540–0.631]; 0.487 |
| Plank 4 / vanilla | 0.484; 0.580 | 0.517; 0.697 | 0.565; 0.696 | 0.521; 0.698 |
| Paper default / vanilla | 0.847; 0.770 | 0.652; 0.676 | 1.275; 0.656 | 1.057; 0.591 |
| Plank 4 / Plank default | 0.848; 1.473 | 0.849; 1.432 | 0.841; 1.518 | 0.839; 1.433 |

Like-for-like notes:
- At view 32 all three servers sent the same 3,725 chunks in every run. At view 16 Plank and
  vanilla sent 1,057 and Paper 1,169, so the Paper r16 rows cover a different chunk set.
- Paper also brings far more chunks to FULL beyond the sent set at r16 (2,650–3,009 against
  1,400–2,140 for Plank and 1,555–1,849 for vanilla) and at r32 (4,761 against 4,247–4,489
  for Plank), so per sent chunk it does more work. Plank's counts differ from Paper's the way
  they did on 2026-12-06.
- Peak RSS is 0.3–0.6 GiB for Plank against 6.6–6.9 GiB for Paper and vanilla, but both run a
  fixed, pre-touched 6 GiB heap, so that comparison measures the flags.
- Plank's `Done` line comes about 2 s (4 CPUs) to 2.8 s (2 CPUs) after the process starts on a
  fresh world, vanilla's 3.2–5.1 s and Paper's 11.1–15.4 s (the figures each server prints;
  host process, 6 GiB heap).

### Idle footprint (`worldlab bench footprint`)

Per server: a fresh start on an empty folder (a new normal world, seed 1234567890, structures
on, view and simulation distance 10), an idle window of 60 s, a clean stop, a second start on
the saved world and another 60 s window, then 50 idle bots (each answers keep-alives and sends
client ticks), 60 s of settling while the join chunks generate, and a 60 s window with one
`/tick query` at 5, 15, … 55 s (six samples). Idle CPU is over the last 30 s of the window. "Wall" is from the
start of the process (containers: `docker start`) to the `Done` line, so for the containers it
includes the image's own entry script and the JVM start (10–14 s on these VMs: vanilla's own
`Done` figure is 2.7–4.5 s against 13–19 s of wall). RSS is at the end of the window.

| CPUs | Server | Start fresh (wall / own `Done`) | Start existing (wall / own `Done`) | RSS fresh | RSS existing | Idle CPU | Threads |
|---|---|---|---|---:|---:|---:|---:|
| 2 | Plank | 2.7 s / 2.7 s | 0.1 s / 0.1 s | 70 MiB | 53 MiB | 0.1 % | 13 |
| 2 | Paper | 19.8 s / 14.1 s | 16.4 s / 10.8 s | 1,713 MiB | 1,886 MiB | 1.9 % | 48 |
| 2 | vanilla | 18.8 s / 4.5 s | 14.6 s / 0.3 s | 1,630 MiB | 1,143 MiB | 0.6 % | 28 |
| 4 | Plank | 1.8 s / 1.8 s | 0.1 s / 0.1 s | 70 MiB | 53 MiB | 0.1 % | 17 |
| 4 | Paper | 15.6 s / 10.6 s | 12.4 s / 7.9 s | 2,129 MiB | 2,084 MiB | 2.2 % | 51 |
| 4 | vanilla | 13.3 s / 2.8 s | 11.0 s / 0.3 s | 1,699 MiB | 1,209 MiB | 0.6 % | 32 |

| CPUs | Server (50 idle bots) | RSS | CPU | MSPT mean | p95 | p99 | TPS |
|---|---|---:|---:|---:|---:|---:|---:|
| 2 | Plank | 233 MiB | 19.5 % | 7.75 | 8.22 | 8.52 | 20.00 |
| 2 | Paper | 2,399 MiB | 26.2 % | 6.27 | 9.85 | 19.13 | 20.00 |
| 2 | vanilla | 1,921 MiB | 32.4 % | 8.17 | 10.87 | 23.57 | 20.01 |
| 4 | Plank | 246 MiB | 21.4 % | 8.23 | 9.07 | 9.75 | 20.00 |
| 4 | Paper | 2,523 MiB | 25.5 % | 5.60 | 6.72 | 11.00 | 20.00 |
| 4 | vanilla | 2,048 MiB | 35.8 % | 7.50 | 8.65 | 13.05 | 19.99 |

All 50 bots stayed connected in every run. The JVM figures depend on the heap setting (2 GiB
here): Paper's and vanilla's resident sets are mostly heap the JVM has chosen to keep, so the
RSS gap is an upper bound on what a tuned JVM would show.

Findings:
- Plank is ahead of both Java servers on start-up (an existing world is ready in 0.1 s, a fresh
  one in 1.8–2.7 s), idle memory (53–70 MiB against 1.1–2.1 GiB), idle CPU and the cost of
  50 idle players (10 % of the memory and 74–84 % of the CPU of Paper).
- It is not ahead on the tick time of those 50 idle bots: Paper's mean is 19% lower on 2 CPUs
  and 32% lower on 4 (Plank 7.8–8.2 ms against 5.6–6.3 ms), and Plank's mean is within 10% of
  vanilla's (5% lower on 2 CPUs, 10% higher on 4). Plank's p99 is much lower on 2 CPUs (8.5 against 19.1 ms) and 11% lower on 4.
- Chunk generation: Plank is now faster than Paper in every cell (0.52–0.94 of its time at the
  servers' defaults), and 0.57–0.63 of vanilla's. It is not ahead on CPU per chunk when its
  worker count is raised: with 4 workers it spends 1.02–1.18× the CPU per chunk of Paper's
  single default worker on three of the four cells, and its CPU per chunk grows 1.4–1.5× from
  its default to 4 workers.
- On 4 CPUs the mob scenario's mean tick is 5% slower than Paper's (p99 10% better).
- Vanilla at 2 and 4 CPUs does not hold 20 TPS with 2,200 mobs and needs 2× Plank's CPU per
  tick.

Caveats:
- Three blocks per cell; the ranges above are the spread between VMs. The one-minute load
  average at the start of a block was 5.7–6.3 (the compile that had just ended; the five-minute
  figure 3.2), unlike the near-idle starts of 2026-12-06. No server ran during the compile.
- The 50-bot window is six `/tick query` samples of 100 ticks per run.
- Vanilla's `Done` figure is measured from its own start, after the JVM and bundler; the
  wall figure includes the image's entry script. Compare Plank with the own-`Done` columns or
  the host-process figures for a start-up without container overhead.
- Each VM built its own Plank binary (same source, same toolchain), so the binaries are not
  byte-identical across VMs.
- Raw results (JSON, logs, host details per VM) are kept outside the repository.

## 2026-12-14 — v1.0 baseline: exploration, redstone/entity load, pregeneration

A baseline before the v1.0 optimisation work, so method and reproducibility matter more than a
verdict. Code under test: `bench/v1-more` (from `feat/foundation` `089d538e`, plus the
benchmark-tooling commits of this branch; the server crates are unchanged), release build,
every setting at its default. Controls: Paper 26.3 build 259 and vanilla 26.3 (the same jar as
in the 2026-12-13 section, sha1 `33680f5f...`, downloaded for the run and never committed), both
on Temurin 25.0.5.1.

Method (the same as the 2026-12-13 section):
- 48 fresh, isolated 6-vCPU / 16 GiB cloud VMs, one block per VM. Each VM builds the release
  binaries from the same source and toolchain (rustc 1.100.1) before its runs, outside every
  measured window; the server order is rotated between blocks.
- Equal thread budgets: the server runs on 2 or 4 logical CPUs (one or two SMT core pairs);
  the bench client, when there is one, runs on the last core. Host processes are pinned with
  `taskset`, Paper's and vanilla's containers through `--cpuset-cpus`.
- Ratios are taken inside a block and reported as median [min–max] over 3 blocks; a table cell
  is the median of the three blocks with the range.
- The Java servers run with Aikar's flags and a fixed, pre-touched 6 GiB heap for the
  pregeneration runs and a 2 GiB heap (`MEMORY=2G`) for the exploration and load runs, where
  they are the `itzg/minecraft-server:java25` defaults; the exploration and load JVMs are host
  processes with the same flags (the same arrangement for all three servers). Plank is always a
  host process.
- Same properties everywhere (view and simulation distance, seed, difficulty, game rules,
  `online-mode=false`, `pause-when-empty-seconds=-1`, compression threshold 256).

Reproduce: `worldlab bench run --server plank|paper|vanilla` (exploration), `worldlab load`
(load, on a server the caller started), `worldlab chunkgen chunky|plank-pregen` plus
`worldlab chunkgen scan` (pregeneration). Raw results are kept outside the repository.

New tooling of this round: `worldlab bench` gained `kind explore` (bots walk straight outward
from a ring instead of pacing a line, the world is only a small spawn square and the rest is
generated while they move, and each bot records the chunks it received and the longest gap
between two of them), and `worldlab load` runs a `ticks`-format scenario on one already-running
server over RCON and reads `/tick query` every 100 game ticks. The scaled load scenarios are
`scenarios/bench/load/load-{hopper-chain,observer-clocks,piston-doors,crop-farm,tnt-field}.txt`
(16 hopper chains, 16 observer clocks, 8 piston doors, 4 crop farms, a 12 × 12 TNT field).

### Exploration (`bench explore-10` / `explore-25`)

Ten or 25 bots start on a ring 24 or 20 blocks from the centre of a fresh noise world (fixed
seed 1234567890; only a 13 × 13-chunk spawn square is pregenerated so the servers start alike)
and walk straight outward at sprint speed (0.28 blocks per client tick) for 600 ticks, view
distance 10, simulation distance 10. The window is six samples of 100 game ticks; there is no
warm-up, so it starts as the walk does. MSPT is each server's own `/tick query`.

| Bots | CPUs | Server | MSPT mean | p95 | p99 | TPS | CPU ms/tick | RSS MiB |
|---:|---:|---|---:|---:|---:|---:|---:|---:|
| 10 | 2 | Plank | 10.32 [9.70–10.33] | 17.18 | 20.98 | 20.0 | 56.17 | 250 |
| 10 | 2 | Paper | 14.58 [13.12–14.80] | 24.47 | 57.97 | 20.0 | 94.38 | 2,201 |
| 10 | 2 | vanilla | 14.33 [14.07–14.65] | 27.18 | 44.28 | 20.0 | 92.27 | 1,810 |
| 10 | 4 | Plank | 6.87 [6.63–7.08] | 13.22 | 15.70 | 20.0 | 47.92 | 280 |
| 10 | 4 | Paper | 6.38 [6.32–6.73] | 11.58 | 25.33 | 20.0 | 70.62 | 2,439 |
| 10 | 4 | vanilla | 9.20 [8.95–9.35] | 19.70 | 32.65 | 20.0 | 93.00 | 1,892 |
| 25 | 2 | Plank | 15.97 [14.78–17.40] | 25.10 | 31.93 | 20.0 | 73.02 | 260 |
| 25 | 2 | Paper | 19.25 [17.75–21.12] | 31.90 | 59.57 | 20.0 | 98.47 | 2,117 |
| 25 | 2 | vanilla | 18.87 [17.20–21.40] | 34.63 | 58.43 | 20.0 | 97.12 | 1,816 |
| 25 | 4 | Plank | 9.65 [9.58–9.85] | 17.08 | 19.68 | 20.0 | 67.02 | 293 |
| 25 | 4 | Paper | 8.23 [8.05–9.00] | 15.82 | 30.97 | 20.0 | 82.18 | 2,459 |
| 25 | 4 | vanilla | 12.70 [12.48–12.82] | 28.02 | 45.68 | 20.0 | 119.43 | 1,935 |

Ratios inside a block, median [min–max]:

| Bots | CPUs | Ratio | Mean | p95 | p99 | CPU/tick | RSS |
|---:|---:|---|---|---|---|---|---|
| 10 | 2 | Plank / Paper | 0.698 [0.665–0.787] | 0.702 | 0.361 | 0.600 | 0.113 |
| 10 | 2 | Plank / vanilla | 0.721 [0.662–0.733] | 0.645 | 0.472 | 0.609 | 0.139 |
| 10 | 4 | Plank / Paper | 1.052 [1.050–1.076] | 1.175 | 0.590 | 0.679 | 0.115 |
| 10 | 4 | Plank / vanilla | 0.767 [0.709–0.770] | 0.640 | 0.458 | 0.515 | 0.148 |
| 25 | 2 | Plank / Paper | 0.824 [0.768–0.900] | 0.781 | 0.623 | 0.744 | 0.119 |
| 25 | 2 | Plank / vanilla | 0.813 [0.784–0.928] | 0.757 | 0.530 | 0.760 | 0.141 |
| 25 | 4 | Plank / Paper | 1.172 [1.094–1.190] | 1.061 | 0.636 | 0.819 | 0.119 |
| 25 | 4 | Plank / vanilla | 0.773 [0.748–0.776] | 0.620 | 0.431 | 0.568 | 0.151 |

Chunks per bot and chunk arrival lag (client side, over the window): Plank 376–402 chunks per
bot, Paper 349–456, vanilla 272–343; the longest gap between two chunk packets of one bot is
2.7–4.4 s on Plank, 3.7–7.8 s on Paper and 3.3–4.3 s on vanilla. Paper sent the most chunks at
4 CPUs (456 against Plank's 377 for 10 bots), so per-chunk work is not equal across the rows.

### Redstone and entity load (`worldlab load`)

Each scaled scenario runs on a fresh classic-flat world, frozen while it is built, then steps
for its fixed window (hopper 240, observer 400, piston 40, crop 600, TNT 200 ticks) with
`random_tick_speed` 4096 for the crop farm (the scenario's own rule) and 0 otherwise. The
window is read in 100-tick samples. All three servers accept the same `setblock`/`fill`
commands. MSPT is the server's `/tick query`.

**The crop farm rows for Plank are not valid:** see the correction in the section of 2026-12-29.

| Scenario | CPUs | Server | MSPT mean | p95 | p99 | TPS | CPU ms/tick | RSS MiB |
|---|---:|---|---:|---:|---:|---:|---:|---:|
| hopper ×16 | 2 | Plank | 0.33 | 0.60 | 4.00 | 20.1 | 0.54 | 60 |
| hopper ×16 | 2 | Paper | 0.57 | 1.40 | 2.57 | 20.0 | 3.83 | 2,422 |
| hopper ×16 | 2 | vanilla | 0.53 | 1.60 | 3.27 | 20.0 | 3.62 | 2,325 |
| hopper ×16 | 4 | Plank | 0.33 | 0.57 | 4.03 | 20.0 | 0.58 | 60 |
| hopper ×16 | 4 | Paper | 0.50 | 1.17 | 2.20 | 20.0 | 3.33 | 2,452 |
| hopper ×16 | 4 | vanilla | 0.43 | 1.23 | 2.27 | 20.0 | 4.54 | 2,353 |
| observer ×16 | 2 | Plank | 0.60 | 1.40 | 1.52 | 20.0 | 0.82 | 55 |
| observer ×16 | 2 | Paper | 0.55 | 1.30 | 4.47 | 20.0 | 5.22 | 2,420 |
| observer ×16 | 2 | vanilla | 0.52 | 1.22 | 2.65 | 20.0 | 4.20 | 2,319 |
| observer ×16 | 4 | Plank | 0.60 | 1.40 | 1.50 | 20.0 | 0.82 | 55 |
| observer ×16 | 4 | Paper | 0.45 | 0.93 | 2.12 | 20.0 | 4.55 | 2,444 |
| observer ×16 | 4 | vanilla | 0.45 | 0.98 | 1.95 | 20.0 | 4.80 | 2,358 |
| piston doors ×8 | 2 | Plank | 0.20 | 0.30 | 1.50 | 20.0 | 0.50 | 56 |
| piston doors ×8 | 2 | Paper | 0.70 | 1.10 | 18.30 | 20.0 | 7.50 | 2,422 |
| piston doors ×8 | 2 | vanilla | 0.70 | 1.90 | 22.40 | 20.1 | 8.00 | 2,318 |
| piston doors ×8 | 4 | Plank | 0.20 | 0.30 | 1.50 | 20.0 | 0.25 | 56 |
| piston doors ×8 | 4 | Paper | 0.60 | 0.80 | 16.00 | 20.2 | 8.00 | 2,439 |
| piston doors ×8 | 4 | vanilla | 0.50 | 1.30 | 14.20 | 20.0 | 8.50 | 2,355 |
| crop farm ×4 | 2 | Plank | 0.20 | 0.20 | 0.20 | 20.0 | 0.40 | 54 |
| crop farm ×4 | 2 | Paper | 24.13 | 28.20 | 62.42 | 20.0 | 28.97 | 2,420 |
| crop farm ×4 | 2 | vanilla | 45.25 | 48.98 | 66.53 | 19.5 | 51.82 | 2,325 |
| crop farm ×4 | 4 | Plank | 0.18 | 0.20 | 0.20 | 20.0 | 0.38 | 54 |
| crop farm ×4 | 4 | Paper | 23.42 | 25.20 | 46.77 | 20.0 | 27.62 | 2,474 |
| crop farm ×4 | 4 | vanilla | 47.50 | 49.20 | 57.28 | 19.8 | 52.60 | 2,355 |
| TNT field 12×12 | 2 | Plank | 1.05 | 0.35 | 74.35 | 20.0 | 1.25 | 63 |
| TNT field 12×12 | 2 | Paper | 2.85 | 4.80 | 170.10 | 20.0 | 13.25 | 2,432 |
| TNT field 12×12 | 2 | vanilla | 5.65 | 7.50 | 405.70 | 20.0 | 16.55 | 2,325 |
| TNT field 12×12 | 4 | Plank | 1.05 | 0.35 | 74.30 | 20.0 | 1.25 | 63 |
| TNT field 12×12 | 4 | Paper | 2.20 | 3.55 | 115.00 | 20.0 | 14.75 | 2,463 |
| TNT field 12×12 | 4 | vanilla | 3.65 | 4.65 | 248.45 | 20.0 | 15.30 | 2,350 |

Plank / Paper and Plank / vanilla ratios of the mean, median [min–max]:

| Scenario | CPUs | Plank / Paper | Plank / vanilla | Plank / Paper CPU/tick |
|---|---:|---|---|---|
| hopper ×16 | 2 | 0.588 [0.556–0.625] | 0.625 [0.588–0.625] | 0.146 |
| hopper ×16 | 4 | 0.667 [0.625–0.714] | 0.769 [0.667–0.769] | 0.169 |
| observer ×16 | 2 | 1.091 [0.857–1.143] | 1.143 [1.091–1.143] | 0.163 |
| observer ×16 | 4 | 1.333 [1.333–1.500] | 1.333 [1.091–1.412] | 0.176 |
| piston doors ×8 | 2 | 0.286 [0.250–0.286] | 0.286 [0.286–0.333] | 0.067 |
| piston doors ×8 | 4 | 0.333 [0.333–0.333] | 0.400 [0.333–0.400] | 0.037 |
| crop farm ×4 | 2 | 0.008 | 0.004 | 0.014 |
| crop farm ×4 | 4 | 0.008 [0.005–0.008] | 0.004 [0.002–0.004] | 0.014 |
| TNT field 12×12 | 2 | 0.368 [0.344–0.389] | 0.186 [0.181–0.191] | 0.098 |
| TNT field 12×12 | 4 | 0.477 [0.477–0.553] | 0.288 [0.273–0.304] | 0.086 |

### Pregeneration (`worldlab chunkgen`, radius 32 chunks = 4,225 chunks, 1,025 blocks wide)

Fresh world, seed 1234567, structures on, view distance 32. Paper pregenerates with the Chunky
plugin (1.5.66), Plank with its own start-up pregeneration (`plank-pregen-radius=32`, light
written trusted). The measured window is `chunky start` to Chunky's finished line plus
`save-all flush`, or the `Pregenerating` to `Time elapsed` lines of Plank's log; CPU is the
server process over that window. Vanilla cannot run plugins and so has no bulk pregenerator:
it is left out.

| CPUs | Server | Seconds | Chunks/s | CPU s | Region MiB | Peak RSS MiB |
|---|---:|---:|---:|---:|---:|---:|
| 2 | Plank | 93.6 [93.5–93.8] | 45.1 | 98.8 | 36.9 | 342 |
| 2 | Paper | 80.0 [79.6–80.9] | 52.8 | 114.7 | 53.2 | 6,693 |
| 4 | Plank | 40.9 [40.2–45.4] | 103.3 | 111.0 | 36.9 | 448 |
| 4 | Paper | 69.8 [68.9–70.2] | 60.6 | 101.2 | 53.2 | 6,873 |

Paper / Plank ratios inside a block, median [min–max]:

| CPUs | Seconds | Chunks/s | CPU s | Region bytes |
|---|---:|---:|---:|---:|
| 2 | 0.853 [0.851–0.864] | 1.173 [1.157–1.174] | 1.162 [1.150–1.197] | 1.441 |
| 4 | 1.684 [1.539–1.745] | 0.594 [0.573–0.650] | 0.912 [0.865–0.933] | 1.441 |

### Findings

- Exploration is ahead of both Java servers at 2 CPUs (mean 0.70–0.82 of Paper's, p99
  0.36–0.62) and uses 0.60–0.74 of Paper's CPU per tick. At 4 CPUs it is behind Paper on the
  mean: 5 % slower with 10 bots and 17 % slower with 25 (p95 18 % and 6 % higher).
- The load benchmarks are mostly ahead on the mean (hopper 0.59–0.67, piston 0.29–0.33, TNT
  0.37–0.48 of Paper), and Plank uses 0.04–0.18 of Paper's CPU per tick. It is not ahead on the
  observer clock (1.09× at 2 CPUs, 1.33× at 4) and on the hopper chain's p99 (1.5–1.8×). The
  crop farm's 100× gap is a draw-model difference, not a skipped workload (see Caveats).
- Pregeneration is behind Paper at 2 CPUs (93.6 s against 80.0 s) and ahead at 4 (40.9
  against 69.8). Its CPU is lower at 2 CPUs and higher at 4. Its region files are 31 %
  smaller (36.9 against 53.2 MiB), and its RSS is 0.05–0.07 of the JVM's.

### Where Plank is NOT ahead

- **Exploration at 4 CPUs:** mean 1.05× Paper with 10 bots and 1.17× with 25; p95 also higher.
- **Observer clocks:** mean 1.09× Paper at 2 CPUs and 1.33× at 4.
- **Hopper chain p99:** 1.55× Paper at 2 CPUs and 1.83× at 4 (mean and p95 are better).
- **Pregeneration at 2 CPUs:** 17 % slower than Paper (Plank's CPU is 14 % lower, so it does
  not use the second core as well).
- **Pregeneration CPU at 4 CPUs:** 10 % more CPU seconds than Paper for 41 % less time.

### Caveats

- Three blocks per cell, one VM per block, so the ranges are the spread between VMs, not a
  confidence interval.
- Exploration generates animals as new chunks are created (both servers do, with different
  draws): the end-of-run census counted falling blocks and dropped items on both, and the
  entity cost is part of the tick but not controlled.
- The chunk sets differ between servers (Paper sent more chunks per bot at 4 CPUs), so MSPT is
  the cost of each server's own work, not of an identical chunk set. The chunk arrival gap is
  measured on the bench client and includes send pacing and the network.
- The piston-door and TNT runs are bursts (one trigger, then the explosion); a 100-tick sample
  spreads a spike over its p99, and the TNT field's p95 is below its mean for that reason.
- The crop-farm gap was investigated rather than taken at face value: the same scaled
  scenario run through `worldlab ticks` compares the end state exactly and is EQUAL over 289
  chunks (crop ages, grass, farmland moisture, sugar cane, block entities), so Plank does
  grow the crops. `random_tick_speed 4096` is read from the rules at tick time
  (`block_world.rs`) and `/forceload` chunks are entity-ticking without a player (unit-tested in
  `chunks/ticking.rs`), so nothing is skipped. The cost difference is the per-section draw
  model: Plank checks a section's random-tick list once and returns before drawing when it is
  empty (`world/random_ticks.rs`, pinned by a unit test), while the Java servers spend all
  4096 draws of a section; the end state is the same, the wasted draws are not. The ticks
  comparison had a player joined, so it does not by itself isolate the forced-only case, but
  the forced tickets are the same list `tick_random` walks.
- The Java pregeneration RSS includes the fixed, pre-touched 6 GiB heap, so the memory
  comparison there is a flags comparison (as in the 2026-12-13 section); the 2 GiB heap of the
  exploration and load runs is the image default.
- Plank's pregeneration CPU is reconstructed from the job's CPU sampler between its
  `Pregenerating` and `Time elapsed` log lines; Paper's is read from the server process.

## 2026-12-15 - Chunk CPU sampling profile

Code under test: `perf/profile` at `5f88a89a` (the `integ/perf` tree), seed 1234567,
structures on, fresh normal worlds. Machine: a 6-vCPU Linux VM (AMD EPYC 9J14, 3 cores
with 2 SMT threads each), one job at a time, the server pinned to all 6 CPUs.

Method and its limits:
- `perf` is not available in the measurement VM (no perf binary, unprivileged runner,
  `perf_event_paranoid=4`, no root and no package install), so this profile uses a
  benchmark-only in-process sampling profiler instead: pprof-rs at 199 Hz of process CPU
  time (`SIGPROF`/`ITIMER_PROF`), unwinding through frame pointers, behind a `profiler`
  feature of `plank-server`. `SIGUSR1` starts it and `SIGUSR2` writes the report, so each
  window brackets exactly one workload. The feature, the workers knob and the patch are
  never committed; the shipped binary has neither.
- Cells: startup pregeneration of radius 32 (4,225 chunks via `plank-pregen-radius`) with
  1 and 4 generation workers (`PLANK_BENCH_GEN_WORKERS`, benchmark-only), and a cold
  client join at view distance 32 (the client received 3,725 chunks). Every cell is a
  fresh world; the view client ran on the same VM.
- The sampler gives 19.3k-21.3k samples per window (about 195 per CPU second, 97 % of the
  nominal rate), so shares down to about 0.5 % are meaningful. Small functions are split
  by monomorphization and inlining, and self time has the usual skid of an interrupt
  sampler; the shares are still the first measurement here without guard overhead.
- Stage rows are a partition: each sample counts once, for the innermost frame whose
  crate, module or function name matches the stage. Generic helpers go to the nearest
  named ancestor, so section and palette work sits under block writes even when a light
  pass caused it. The raw folded stacks, line-level leaf files and per-thread counts are
  kept outside the repo.

| Cell | Chunks | Wall | Server CPU | CPU per chunk | Samples |
|---|---|---|---|---|---|
| pregen r32, 1 worker | 4,225 | 95.1 s | 98.3 s | 23.3 ms | 19,272 |
| pregen r32, 4 workers | 4,225 | 30.7 s | 109.8 s | 26.0 ms | 21,304 |
| cold view r32, 1 worker | 3,725 | 87.6 s | 101.1 s | 27.1 ms | 19,527 |

Thread split of the samples: pregen 1 worker 97.3 % in the single pregen thread and 2.7 %
chunk IO; pregen 4 workers 30.4 / 29.0 / 21.1 / 17.6 % over the four pregen threads and
1.9 % chunk IO; the view 92.1 % generation worker, 4.3 % server thread, 2.7 % chunk IO and
1.0 % network IO.

Stage shares, pregen 1 worker / pregen 4 workers / cold view:

| Stage | w1 | w4 | view |
|---|---|---|---|
| Column fill, block writes (sections, palette, bit storage) | 24.4 % | 27.0 % | 27.3 % |
| Biome fill (multi-noise search, climate distance, biome zoom) | 11.9 % | 14.6 % | 11.1 % |
| Aquifer | 10.7 % | 12.7 % | 11.2 % |
| Features/decoration | 10.8 % | 8.6 % | 6.5 % |
| Surface rules | 8.8 % | 8.8 % | 7.9 % |
| Noise volumes | 9.1 % | 6.8 % | 9.6 % |
| Rest of the density graph (sampler, interpolation, squeeze, cache) | 7.4 % | 5.8 % | 7.7 % |
| Allocation/free | 3.6 % | 2.2 % | 2.9 % |
| Structure starts/references | 2.9 % | 3.4 % | 3.9 % |
| Other worldgen | 2.3 % | 3.7 % | 2.2 % |
| Light engine | 2.0 % | 2.0 % | 0.5 % |
| Serialization/compression/region IO | 1.8 % | 1.3 % | 2.7 % |
| Interpolation | 1.8 % | 1.2 % | 1.8 % |
| Carvers | 1.0 % | 1.0 % | 1.7 % |
| Storage/other | 0.9 % | 0.3 % | 1.1 % |
| Locks/waits/idle | 0.4 % | 0.3 % | 0.3 % |
| Heightmaps | 0.4 % | 0.5 % | 0.2 % |
| Network encode | 0.0 % | 0.0 % | 0.1 % |
| Chunk pipeline/dispatch | 0.0 % | 0.0 % | 1.3 % |

Top 25 functions by self time, pregen r32, 1 worker:

| Share | Function |
|---|---|
| 5.7 % | `NoiseAquifer::substance` |
| 4.3 % | `i64::wrapping_add` |
| 4.1 % | `core::ptr::copy_nonoverlapping::<u8>` |
| 3.7 % | `SurfaceGenerator::evaluate_ore_vein` |
| 2.6 % | `SurfaceGenerator::apply_with` |
| 2.5 % | `Sampler::volume` |
| 2.4 % | `Result<u16, TryFromIntError>::unwrap_or_default` |
| 2.2 % | `BitStorage::locate` |
| 2.2 % | `RangeInclusive<i32>::is_empty` |
| 2.2 % | `f64::from(i32)` |
| 2.1 % | `SurfaceGenerator::block_biome` |
| 1.9 % | `core::intrinsics::rotate_left::<u64>` |
| 1.9 % | `Sampler::value` |
| 1.8 % | `GradientNoise::add_to_volume_with` |
| 1.7 % | `noise::lerp` |
| 1.7 % | `sampler::interpolate_blocks` |
| 1.7 % | `u32::is_power_of_two` |
| 1.6 % | `Beardifier::sample_unchecked` |
| 1.6 % | `Section::set_block` |
| 1.6 % | `climate::parameter_distance` (closure) |
| 1.5 % | `<[u8]>::eq` |
| 1.5 % | `PalettedContainer::get` |
| 1.5 % | `Parameter::distance` |
| 1.4 % | `SurfaceGenerator::evaluate_condition` |
| 1.4 % | `f64::sin` |

The 4-worker and view cells reorder these but not the story: `NoiseAquifer::substance` is
first in all three (5.6-6.2 %), `SurfaceGenerator` and `PalettedContainer`/`BitStorage`
next, and the view adds `ColumnZoom::cell`, `rotate_left::<usize>`, `noise::lerp` and
`block_index`/`has_fluid` from the server-side send path.

Density graph nodes by inclusive share, pregen 1 worker (the rows overlap: these are
inclusive shares, not a partition):

| Node | Share |
|---|---|
| `NoiseGenerator::fill` (noise octaves) | 28.5 % |
| `NoiseGenerator::fill_with` | 16.4 % |
| `Sampler::volume` | 15.9 % |
| `ChunkNoise::sample_volume` | 15.2 % |
| `Sampler::volume` zip branch (closure 4) | 12.4 % |
| `ChunkNoise::compute_substance` | 11.5 % |
| `NoiseAquifer::substance` | 11.5 % |
| `Sampler::volume` zip branch (closure 12) | 8.1 % |
| `sampler::interpolate_blocks` / `interpolate_volume` | 7.3 % |
| `Sampler::volume` map branch (closure 9) | 7.0 % |
| `SamplerContext::volume_cached` | 5.7 % |
| `sampler::map::<squeeze>` | 5.6 % |
| Aquifer `HashMap::get` | 5.0 % |
| `NoiseAquifer::location` | 4.4 % |
| `sampler::naive_volume` | 4.0 % |
| `Sampler::value` | 3.5 % |

What it says:
- Terrain is 71 % of pregeneration CPU (`build_terrain_chunk` inclusive; 79 % with 4
  workers, 77 % in the view) and the rest of the chunk pipeline - decoration, surface,
  light, save - about 23 %. The density graph is not the whole cost: block writes,
  aquifer, biome search, surface rules and features are as large together.
- The largest stage in every cell is writing blocks into sections (24-27 %: palette and
  bit-storage get/set, `Section::set_block`), ahead of the density graph and noise
  (13-17 % together), the aquifer (11-13 %) and the biome/climate search (11-15 %).
- The phase-2 ideas this profile supports, in priority order (the ceiling is the share of
  CPU the idea could remove if it removed the whole stage):
  1. Section write path (ceiling 24-27 %): bulk fills and a direct palette/bit-storage
     fast path for terrain and decoration writes.
  2. Density graph and noise (ceiling about 16-17 %): column plans that replicate
     Y-invariant subgraphs (A1), cross-chunk corner sharing (B5), SIMD over X/Z lanes
     (B4); the per-Y Perlin reuse is already merged.
  3. Aquifer (ceiling 11-13 %): the anchor cache keyed by coordinate parity (A4) and
     bound-driven short-circuit (B2); `substance` is 11.5 % of CPU on its own and most
     of it is `location` plus the aquifer HashMap.
  4. Biome/climate search (ceiling 11-15 %): last-hit cache plus a coarse climate grid
     (B7).
  5. Surface rules (ceiling 8-9 %): the ore-vein and condition evaluation is the biggest
     single function group after the aquifer.
  6. Features/decoration (ceiling 6.5-10.8 %) and structure starts (3-4 %): per-chunk
     structure-start caching (B7).
- Low ceilings, not worth phase-2 work now: allocation and buffer reuse at 2-4 %
  (consistent with the earlier dropped temporary-density-storage experiment), light
  0.5-2 % (B6), compression and region IO 1-2 % (B9), network encode 0.1 %, carvers
  1-2 %, heightmaps under 0.5 %, and locks/waits under 0.5 % - workers are not stalling.
- Four workers cut wall time 3.1x for 12 % more CPU per chunk (SMT contention, the same
  direction as the earlier 22 % terrain figure), and the four pregen threads are uneven
  (30/29/21/18 %), so the 4-worker tail is a scheduling effect, not a stage.

## 2026-12-15 - Density reuse (A1 column plans, B5 corner sharing)

Structural reuse in the density graph, from the sampling profile above (`perf/profile`
at `5f88a89a`): the density graph plus noise is 13-17 % of chunk CPU, and
`NoiseGenerator::fill` is 28.5 % inclusive.

### A1: Y-invariant subgraphs, once per column

At a fixed `(x, z)` these nodes do not depend on Y in the overworld:

- the `continents`, `erosion` and `ridges` noises (`y_scale: 0.0`) and `ridges_folded`;
- the `shift_x`/`shift_z` noises, and the `jagged` noise (`y_scale: 0.0`);
- the `offset`, `factor` and `jaggedness` splines built over them, and the `offset` term
  of `depth`;
- `temperature` and `vegetation` (the biome fill, not the terrain density).

How often they are evaluated per column today: the compiler already wraps every child
that lacks an axis of its parent in a slice at coordinate 0 (`SliceUniformAxes`), so a
Y-invariant subtree compiles to `SliceY(input, 0)`. Volume sampling evaluates the slice
once per `(x, z)` column and replicates it down Y: in the chunk fill the interpolated
input is a 5x5x49 corner volume, so each Y-invariant node runs 25 times per chunk (once
per corner column, one every 4 blocks in x and z) instead of 1,225 times, and the
interpolation itself then fills 384 block Y values from 49 corners. Point sampling is per call, except the biome fill,
which since `b3d15bc7` memoizes each slice per column through `SamplerContext::by_column`.
A1 is therefore already in place; no further Y-invariant subgraph was found (the rest of
the density cost is genuinely 3D: `base_3d_noise`/blended noise, the cave noises and the
Y gradients), so nothing was committed for it.

### B5: cross-chunk corner sharing (dropped)

A chunk's 5x5 corner columns on its borders are the same world columns, with the same 49
Y samples, as its neighbours': each is computed by up to four chunks. A bounded
per-thread cache (no locks; one cache per interpolated node, rows in a ring by z, columns
FIFO-capped) was implemented to serve them, with caching skipped for nested
interpolations and when the chunk's beardifier contributes. Exactness was proven before
measuring: bit patterns of all 55 extracted density functions of the overworld, nether
and end settings at seeds 0 and 1234567 over two volumes, the final density volume of
consecutive chunks, and the whole `plank-worldgen` suite (goldens included) - all identical.

Measured with the A/B kit (`integ/perf` base, duplicate baseline, 3 blocks, no Paper),
CPU per chunk, candidate / baseline, median [min-max], same direction in every block:

| Cell | Noise band (run 1 / run 2) | Split by row and column run | Rows with equal runs merged |
|---|---:|---:|---:|
| view r32, 1 worker | 0.4 / 1.4 % | 1.048 [1.039-1.054] | 1.031 [1.024-1.033] |
| view r32, 4 workers | 0.7 / 0.5 % | 1.043 [1.039-1.044] | 1.026 [1.025-1.027] |
| bulk r32, 1 worker | 1.2 / 0.3 % | 1.035 [1.017-1.059] | 1.025 [1.024-1.025] |
| bulk r32, 4 workers | 0.8 / 0.5 % | 1.040 [1.036-1.049] | 1.021 [1.019-1.026] |

Both variants are slower than the baseline, beyond the noise band in all four cells.
Merging rows with the same miss pattern (one volume call per chunk, as before) keeps the
Y lattice setup from being repeated but is still a 2-2.6 % regression: the saved fraction
of corner sampling (about a third of it) does not cover the added cache lookups, the
changed volume shapes seen by the inner caches, and the per-thread cache footprint. B5 is
dropped; the work is not committed.

## 2026-12-15 - Chunk generation baseline at server level

Server-level baseline for the chunk-generation work: how much server CPU Plank spends per
generated chunk against Paper 26.3 build 259, with a duplicate baseline to measure the noise.
Code under test: Plank `perf/baseline` -- `integ/perf` `5f88a89a` plus one benchmark-only
worldlab commit (`dae18567`: first-arrival time and 65x65 square coverage in the results; the
server crates are unchanged) -- release build. Paper 26.3 build 259 on Temurin 25.0.5.1 with
Aikar's flags and a fixed 6 GiB heap; Paper pregenerates with Chunky 1.5.120. The duplicate
baseline is the same Plank binary run a second time (A/A).

Method:
- 3 matched blocks, one fresh, isolated 6-vCPU / 16 GiB cloud VM per block (AMD EPYC 9J14,
  3 cores with 2 SMT threads each, Docker 29.1.3); the cell order and the variant order are
  rotated per block, and no two servers of a block run at once.
- A 4-logical-CPU server budget in every cell (two cores): the server is pinned to 4 logical
  CPUs and the bench client to the last core. Generation workers: Plank through the
  benchmark-only `PLANK_BENCH_GEN_WORKERS` override, Paper through
  `chunk-system.worker-threads`, at 1 and at 4 per cell.
- Fresh normal world per run, seed 1234567, structures on, view distance 32, simulation
  distance 10, spawn protection 0, Paper's chunk send/load/generate rate limits off.
- Cells: `view` is one cold join at radius 32, measured to 3725 received chunks (the same set
  on all three variants); `bulk` is the 65x65 = 4225-chunk square around spawn, Plank with
  `plank-pregen-radius=32` and Paper with Chunky over the same square. Metric: the server
  process's user+system CPU over the measured window divided by the required chunks. Plank's
  pregeneration CPU comes from a 0.5 s process sampler between its `Pregenerating` and
  `Time elapsed` log lines, Paper's from the server process between `chunky start` and
  Chunky's finished line. Flush and stop stay outside the window.
- Ratios are taken inside a block; a cell is the median [min-max] over the 3 blocks. The
  noise band is the largest |duplicate/baseline - 1| over the blocks for that metric.

### CPU per generated chunk

| Cell | Plank ms/chunk | Paper ms/chunk | Plank / Paper | Noise band |
|---|---:|---:|---:|---:|
| view r32, 1 worker | 24.30 [24.18-25.00] | 33.51 [32.74-33.96] | 0.736 [0.725-0.739] | 0.4 % |
| view r32, 4 workers | 38.71 [38.44-39.12] | 42.16 [41.75-43.37] | 0.918 [0.902-0.921] | 0.8 % |
| bulk r32, 1 worker | 22.43 [22.35-22.67] | 23.63 [22.87-24.54] | 0.949 [0.924-0.977] | 0.6 % |
| bulk r32, 4 workers | 31.68 [31.46-31.77] | 33.29 [32.62-33.66] | 0.952 [0.944-0.964] | 0.7 % |

The duplicate baseline's CPU ratio is 0.996-1.004 across the four cells, so the bands above
are run-to-run noise. Plank is below Paper in every cell and beyond the noise in every cell:
26 % less CPU per chunk at view/1, 8 % at view/4, 5 % at bulk/1 and 5 % at bulk/4
(Paper / Plank 1.36, 1.09, 1.05, 1.05). More workers cost more CPU on both servers: Plank
goes from 24.30 to 38.71 ms/chunk in view and from 22.43 to 31.68 in bulk.

### Wall time, memory and arrival

| Cell | Wall s Plank / Paper | Peak RSS MiB Plank / Paper | First chunk s Plank / Paper |
|---|---|---|---|
| view r32, 1 worker | 73.3 [73.2-74.6] / 68.0 [67.3-68.8] | 576 [573-597] / 6,844 [6,807-6,849] | 2.11 [2.10-2.14] / 3.34 [3.29-3.34] |
| view r32, 4 workers | 32.9 [32.8-33.1] / 36.9 [36.7-38.0] | 613 [610-632] / 6,789 [6,773-6,796] | 1.05 [1.03-1.08] / 2.53 [2.41-2.61] |
| bulk r32, 1 worker | 91.8 [91.5-92.8] / 68.4 [67.2-69.9] | 349 [348-372] / 6,841 [6,832-6,862] | - |
| bulk r32, 4 workers | 36.9 [36.8-37.5] / 35.3 [34.6-35.7] | 505 [499-507] / 6,766 [6,744-6,781] | - |

- Paper's RSS is its fixed, pre-touched heap, so the memory row compares flags as much as
  need; Plank's peak is 5-9 % of it.
- view at 1 worker: Plank uses less CPU but is slower in wall (73.3 s against 68.0 s); the
  half-arrival is about the same (41.3 against 40.4 s). At 4 workers Plank is faster in wall
  (32.9 against 36.9 s) and in half-arrival (18.5 against 24.5 s).
- bulk at 1 worker: Paper's wall is 0.75 of Plank's (68.4 against 91.8 s) with more CPU per
  chunk; at 4 workers the wall is about equal (35.3 against 36.9 s).
- Plank delivers the first view chunk earlier at both worker counts (2.11 against 3.34 s,
  1.05 against 2.53 s).

### Bulk correctness

Every coordinate of the inclusive 65x65 square was `minecraft:full` on disk after flush and
stop in all 9 bulk runs (Plank, duplicate and Paper, 3 blocks): 4225/4225, 0 missing, and
0 FULL chunks outside the square. Paper's region files also hold chunks in `terrain`,
`structure_starts`, `initialize_light` and `biomes`, all outside the counted square. The view
chunk sets are identical across the three variants in every block.

### What this does not measure

- It is not a profile: it says what a chunk costs, not where the time goes.
- Only chunk generation. Tick time, mobs, redstone, exploration, memory with players and
  network bandwidth are the `bench/v1-vanilla` scenarios.
- One client, one connection: one cold join at radius 32, no re-joins and no many-player load.
- Not a content differential: the coverage check only tests the stored `full` status; blocks,
  biomes, heightmaps, light and entities are covered by the worldgen goldens and the Paper
  differential suites, not here.
- Not JIT-free: Paper's short windows include interpreter and C2 warm-up; the A/A row is what
  makes the comparison honest.
- Not repeatable across VM generations: absolute times move between VMs; only the within-block
  ratios and the A/A band carry over.

## 2026-12-15 - Aquifer

Code under test: `perf/aquifer` (from `integ/perf`), the `NoiseAquifer` of
`plank-worldgen`. The 2026-12-15 chunk CPU profile put the aquifer at 11-13 % of chunk CPU
(12.3 % inclusive in pregeneration with 1 worker, 10.7 % as a stage partition), with
`NoiseAquifer::substance` at 11.5 % inclusive (5.7 % self), `location` 4.4 % and the aquifer
cell `HashMap::get` 5.0 %. Each block sample ran the 2x3x2 neighbour search with 12 hash
lookups.

### Kept: flat aquifer cell grid (commit f7598ef3)

`substance` only ever asks for cells on a bounded grid: the anchor of a sample plus the
2x3x2 search around it, which for a chunk volume is at most a 3x3x35 grid of 16x12x16 cells.
`AquiferGrid` therefore draws every cell's positional location once at construction (the
factory is positional, so the draws do not depend on order) and stores the cells in one flat
array indexed by `(y, x, z)`; the 12 search offsets are precomputed per grid, so a block
computes its anchor index once and then walks 12 offsets. The surface-level `HashMap` stays:
it is 0.6 % inclusive in the profile (0.61 % `surface_level` plus 0.2 % entry overhead), at
the A/B noise band, so it cannot be proven and was dropped.

Exactness: the same f64 operations in the same order and the same positional draws per
anchor. A unit test hashes the substance sequence of the hash-map implementation (captured
before the change, never regenerated) against the flat grid for the three 26.3 settings with
an aquifer (`overworld`, `amplified`, `large_biomes`), 3 seeds and two chunks including
negative coordinates, at X/Z cell borders and 12-block Y borders: 26,496 sampled calls per
case, all equal. The four settings without an aquifer (`caves`, `floating_islands`, `nether`,
`end`) are covered too. The `plank-worldgen` suite (worldgen goldens for seeds 0 and 1234567
in all three dimensions) passes.

Measured with the shared server-level A/B kit (3 blocks, duplicate baseline, no Paper), CPU
per chunk in ms, median [min-max] of the within-block candidate/base ratio:

| Cell | Base | Candidate | Candidate / base | Noise band |
|---|---:|---:|---:|---:|
| view r32, 1 worker | 24.50 | 22.67 | 0.932 [0.925-0.956] | 1.2 % |
| view r32, 4 workers | 38.88 | 36.66 | 0.941 [0.940-0.946] | 0.2 % |
| bulk r32, 1 worker | 22.43 | 21.04 | 0.939 [0.938-0.946] | 0.6 % |
| bulk r32, 4 workers | 31.65 | 29.99 | 0.948 [0.945-0.951] | 0.6 % |

Every cell is beyond its noise band with the same direction in every block: 5-7 % less CPU
per chunk (the aquifer work it removes was 11-13 % of the profile). Wall time follows CPU
(view/1 0.921, view/4 0.942, bulk/1 0.937, bulk/4 0.946). Peak RSS is flat: the one cell
above its band (bulk/4, 1.004 [0.999-1.004] against 0.2 %) did not reproduce on a repeat of
that cell (1.001 [0.999-1.002]), and the flat grid is smaller than the hash table it
replaces. Chunk sets are identical across variants and every coordinate of the 65x65 bulk
square is `minecraft:full` with no extras.

## 2026-12-15 - Section write path

Code under test: `perf/sections` at `4d8874bc` (base `integ/perf` at `6f1ef1e1`), seed
1234567, structures on, fresh normal worlds. Machine: a 6-vCPU cloud VM, one job at a
time, the server on a 4-logical-CPU budget with the bench client on its own core.

Method: the shared A/B kit, Plank against Plank (no Paper cell), baseline and a duplicate
baseline (the same binary rerun) against the candidate, 3 matched blocks on separate fresh
VMs, the variant and cell order rotated per block. The four cells are start-up
pregeneration of radius 32 and a cold client join at view distance 32, each at 1 and 4
generation workers. The noise band of a metric and cell is the largest
`|duplicate/baseline - 1|` over the blocks; CPU is the server process's user plus system
time over the measured interval per chunk. The profile of the 2026-12-15 section above is
what motivated the changes: block writes into sections were the largest stage (24-27 %),
with `BitStorage::locate`, `u32::is_power_of_two`, `Section::set_block`, `PalettedContainer`
get/set and the palette scans as the hot leaves, and the terrain fill (`build_terrain_chunk`
calling `Section::set_block` once per block) the largest writer.

What changed (one commit per change, all kept):

| Commit | Change |
|---|---|
| `15fb5e84` | `BitStorage` stores one layout hint (`slot_shift`, one byte) at construction; `locate` no longer loads a per-word table or calls `is_power_of_two` per access, and the value mask is a shift of the width. |
| `c46a8fe2` | `PalettedContainer::set` locates once for the read and the write (`BitStorage::Slot`/`get_at`/`set_at`); `Section::set_block` looks up each state's flags once for counts and random ticks; `Chunk::set_block_unmapped`/`store_block` skip their duplicate read when the section is not shared. |
| `b71f6868` | The terrain fill records its writes in a `BlockWriteBatch` and applies them per section: each section's palette and packed storage are built in one pass on a flat buffer and packed once, replaying the per-block palette state machine exactly (same palette order, bits, words, counts and random-tick list). |
| `ca22acb7` | The batch records runs (one column's consecutive writes of a state) instead of single writes, 25x less staging memory. |
| `4d8874bc` | The bit-storage layout hint stays one byte so `BitStorage` keeps its old size (see the dropped result below). |

Results, paired ratios within a block, median [min-max] over 3 blocks:

| Cell | Baseline CPU ms/chunk | Candidate CPU ms/chunk | cand/base CPU | Noise band CPU |
|---|---:|---:|---:|---:|
| view r32, 1 worker | 25.00 | 23.81 | 0.945 [0.945-0.954] | 0.7 % |
| view r32, 4 workers | 39.29 | 37.15 | 0.950 [0.943-0.952] | 0.4 % |
| pregen r32, 1 worker | 22.82 | 21.68 | 0.951 [0.948-0.956] | 0.4 % |
| pregen r32, 4 workers | 31.72 | 29.95 | 0.944 [0.936-0.949] | 0.4 % |

Every cell improves by 4.4-5.6 % less CPU per chunk, in the same direction in every block,
beyond its noise band; wall time follows (0.941-0.951), chunk sets are identical across
variants, and the bulk squares are complete (4,225/4,225 full chunks). Peak RSS is within
noise in every cell (1.001, 1.002, 1.001 and 0.999 against bands of 0.5, 0.4, 0.2 and 0.5 %).

Kept and dropped:
- Kept: the candidate above; one A/B measured the whole set, and the four cells agree.
- Dropped: the first bit-storage layout (two extra fields, `per_word` and `mask`, 16 bytes
  per storage). Its A/B had the same CPU win (0.947-0.954 cand/base) but peak RSS rose
  1.0-1.4 % against bands of 0.2-0.5 % in every cell; hundreds of thousands of storages are
  live in a running server, so the fields were reduced to the one-byte hint and the next
  A/B showed RSS within noise.

Exactness: a unit test replays random and structured write sequences through the per-block
and the batched path and compares the block container (palette order, bits per entry and
packed words), the counts and the random-tick list order; a chunk test compares
`BlockWriteBatch` against `set_block_unmapped` including the chunk flags. The workspace
suite passes (7,322 tests; the worldgen goldens for seeds 0 and 1234567 in all three
dimensions included), as does `clippy --workspace --all-targets -D warnings`.

## 2026-12-15 - Build profile

The release profile is now `lto = "fat"` and `codegen-units = 1` (it was `lto = "thin"` with
cargo's default 16 codegen units). This is a build-level change only: no source line changes,
so what is generated cannot change - and the worldgen goldens below confirm it on the final
profile. `[profile.dev]` and its dependency override are untouched; only `[profile.release]`
changes, so dev and test builds keep their speed.

Method (the server-level A/B contract of `chunk-cpu-design.md`):
- Plank against Plank: baseline (`integ/perf` `5f88a89a`), a duplicate baseline (the same
  binary rerun) and the candidate, in the same block, on fresh, isolated 6-vCPU / 16 GiB
  cloud VMs, one block per VM, rotated order, 3 blocks.
- The server is pinned to 4 logical CPUs, the bench client (`worldlab`) to the last core; a
  fresh normal world per run, seed 1234567, structures on, view distance 32, simulation
  distance 10.
- Four cells: `view r32` (cold join of the test client) and `bulk r32` (start-up
  pregeneration of the 65x65 square) each with 1 and 4 generation workers (the
  benchmark-only `PLANK_BENCH_GEN_WORKERS` override).
- Primary metric: server process user+system CPU over the measured window per generated
  chunk. Ratios are paired inside a block; a table entry is the median [min-max] over the
  three blocks. The noise band is the largest `|duplicate / baseline - 1|` of a metric over
  the blocks; a candidate is kept only if it beats the band in at least one cell, with the
  same direction in every block there, and regresses nothing (CPU, wall, RSS) beyond it.
- The kit is the server-level A/B kit kept outside the repository (a copy extended for profile
  builds and for this tree's chunkgen output). Raw results are kept outside the repository.

### Candidates, each measured alone

CPU per chunk of the candidate over the baseline (1.000 = no change; lower is better), with
the noise band of that cell in the last column:

| Candidate | view r32, 1 worker | view r32, 4 workers | bulk r32, 1 worker | bulk r32, 4 workers | Noise band (view w1/w4, bulk w1/w4) |
|---|---:|---:|---:|---:|---|
| `lto = "fat"` | 0.978 [0.966-0.983] | 0.981 [0.974-0.990] | 0.983 [0.980-0.984] | 0.979 [0.973-0.984] | 0.8 % / 0.4 % / 0.3 % / 0.1 % |
| `codegen-units = 1` | 0.996 [0.981-1.000] (within noise) | 0.989 [0.989-0.995] | 0.990 [0.988-0.998] | 0.987 [0.985-0.995] | 1.1 % / 0.3 % / 0.0 % / 0.8 % |
| mimalloc as the global allocator | 0.979 [0.977-0.996] | 0.981 [0.975-0.987] | 0.983 [0.981-0.986] | 0.975 [0.974-0.979] | 1.7 % / 0.5 % / 0.7 % / 0.2 % |
| `lto = "fat"` + `codegen-units = 1` (kept) | 0.982 [0.964-0.984] | 0.974 [0.971-0.977] | 0.979 [0.979-0.981] | 0.975 [0.974-0.976] | 0.6 % / 1.0 % / 0.5 % / 0.4 % |

- Fat LTO wins in every cell, 2-3 %, and is the strongest single change.
- One codegen unit wins in three cells (1-1.3 %) and is within noise on `view r32` with one
  worker; it does not regress anything.
- mimalloc lowers CPU by 2-2.5 % in every cell but raises peak RSS by 12-29 % in every cell
  (1.229 [1.209-1.248] view w1, 1.294 view w4, 1.285 bulk w1, 1.116 bulk w4, all beyond the
  0.3-0.7 % RSS band), so it is DROPPED under the rule: a chunk-CPU win that costs a quarter
  more memory is a trade-off, not a win. It is also the only candidate that changes code
  (a dependency plus a `#[global_allocator]`), for a gain the LTO settings already cover.
  mimalloc is MIT licensed (GPLv3-compatible) and supports Linux and Windows MSVC (the
  Linux build was the one measured here).
- The combination is the best profile: 1.8-2.6 % less CPU per chunk in all four cells, 1-3 %
  less wall time, and RSS 0.983-0.992 of the baseline.

### Build time and binary size

Same build VM (6 vCPUs), baseline and candidate built one after the other; the candidate is
the second build, so its time is if anything optimistic. `plank` binary of `plank-server`.

| Build | Seconds | vs baseline | Raw bytes | Stripped bytes |
|---|---:|---:|---:|---:|
| baseline (`lto = "thin"`, cu 16) | 226 | - | 178,832,408 | 37,427,008 |
| `lto = "fat"` | 343 | +48 % | 143,123,840 | 32,962,944 |
| `codegen-units = 1` | 198 | -7 % | 143,692,928 | 33,053,424 |
| mimalloc | 211 | -1 % | 179,953,208 | 37,548,848 |
| kept: fat + cu 1 | 303 | +34 % | 136,709,328 | 31,624,320 |

The kept profile makes the release build about a third slower (226 to 303 s on this VM;
+48 % was the worst single sample) and the stripped server binary 15.5 % smaller (23.6 %
smaller unstripped). Dev and test builds are not affected. A PGO build would add a profile
run and a second full build on top; see below.

### Tick check of the kept profile (`mobs-2200`)

The `mobs-2200` scenario (`worldlab bench run`, canonical fixture, 2200 mobs, 2 min warm-up,
36 windows), baseline / duplicate / candidate rotated over 3 blocks on 4-CPU servers:

| Metric | cand / base (median [min-max]) | duplicate / base (A/A) |
|---|---:|---:|
| MSPT mean | 0.970 [0.938-1.001] | 0.997 [0.992-1.122] |
| MSPT p95 | 0.972 [0.946-1.035] | 1.018 [1.013-1.129] |
| CPU ms/tick | 0.958 [0.934-0.997] | 0.996 [0.994-1.105] |
| Peak RSS | 0.991 [0.988-0.994] | 0.999 [0.998-1.002] |

No tick regression: CPU per tick and MSPT are lower in every block, though the noisiest A/A
block spreads by 10 % so this is "no regression", not a proven tick win.

### Exactness

`cargo nextest run --release -p plank-worldgen` on the final profile (fat LTO, one codegen
unit): 298 passed, 10 skipped (the ignored oracle goldens). No golden was regenerated.

### Not in the default build

- **PGO.** It does not fit the project's build as a default: it needs a profile corpus from
  the exact machine and workload, a second full build, and it makes release artifacts
  non-reproducible per user, while the win is workload-specific. Optional local recipe:
  `rustup component add llvm-tools-preview`; build with
  `RUSTFLAGS="-Cprofile-generate=$PWD/pgo-data" cargo build --release -p plank-server -p plank-worldlab`;
  run the chunkgen cells (`view r32` and `bulk r32`, 1 and 4 workers) against that server;
  `llvm-profdata merge -o pgo.profdata pgo-data`; rebuild with
  `RUSTFLAGS="-Cprofile-use=$PWD/pgo.profdata -Cllvm-args=-pgo-warn-missing-function"`.
  It was not measured here: the measurement image has no `llvm-profdata` (the Rust sysroot
  ships only the linker tools) and the toolchain mirrors are registries-only.
- **`target-cpu`.** `RUSTFLAGS="-C target-cpu=x86-64-v3"` (or `native`) typically helps a
  self-hosted build, but never ships by default: Plank runs on any x86-64/ARM machine and on
  both Linux and Windows. Measure it locally with the same A/B before relying on it.

## 2026-12-15 - Biome search

Code under test: `perf/biome` (from `integ/perf` at `5f88a89a`, merged with `integ/perf`
at `900e8459` before the second measurement), the multi-noise biome selection of
`plank-worldgen` (`climate` search) and the biome zoom of `plank-game`. Seed 1234567,
structures on, fresh normal worlds; the shared A/B kit (3 matched blocks on separate fresh
VMs, duplicate baseline, no Paper cell), a 6-vCPU cloud VM with the server on a
4-logical-CPU budget and the bench client on its own core.

Where the profile's 11-15 % goes (the 2026-12-15 chunk CPU sampling profile, pregen
1 worker, raw folded stacks): the biome-fill stage is 11.9 % of samples. Inside it the
nearest-parameter search is the largest part at about 4.2 % of all samples
(`Parameter::distance` 1.5 %, the `parameter_distance` closures 1.6 %, the iterator `Sum`
1.2 %), climate noise sampling about 1.5 %, and the thread-local previous-result map
0.2 %. The rest is biome zoom and biome reads: `SurfaceGenerator::block_biome` is 10 %
inclusive in the surface pass (zoom plus the biome palette get), the `ColumnZoom` closure
4.5 % self in the view profile, and carver and feature biome lookups 4.7 % and 1.3 %.

How the vanilla search behaves (clean-room description): it builds a stable 19-way R-tree
over the ordered parameter points and walks it depth first in stored child order, keeping
the closest leaf; the walk starts from the previous lookup's result as a candidate and
replaces it only when a leaf is strictly closer, so ties keep the previous biome. The tree
shape, child order and hint are unchanged here.

### Kept: bounded distance and a single leaf visit (commit `58e72ae1`)

`parameter_distance` now takes the current minimum as a limit and stops once the partial
sum of squared axis distances cannot beat it (every term is non-negative). A value below
the limit is exact, so callers never mistake a short sum for a full distance. The search
threads that minimum through one `visit`: a subtree is entered only when its bound is
below the minimum, and a leaf's bound is its own distance, so each leaf distance is
computed once instead of twice (it was computed for the bound and again when the leaf was
searched). The previous-result hint is read and updated in one thread-local borrow.

Exactness: unit tests in `climate.rs` compare the search with a brute-force reference
that scans every leaf in tree order with the same previous-result rule
(`ParameterPoint::fitness`, independent of the distance code). They cover tied synthetic
lists (identical points, midpoints), both multi-noise presets with 1,300 random and
boundary targets each, and real router climate for `overworld`, `large_biomes`,
`amplified` and `nether` (large biomes and amplified reuse the overworld biome source).
Every target is checked from a previous-result hint and from an arbitrary leaf hint, so
tie handling is exercised. The `plank-worldgen` suite (worldgen goldens for seeds 0 and
1234567 in all three dimensions) and the workspace suite (7,355 tests) pass.

Measured CPU per chunk, median [min-max] of the within-block candidate/base ratio:

| Cell | Base ms/chunk | Candidate ms/chunk | Candidate / base | Noise band |
|---|---:|---:|---:|---:|
| view r32, 1 worker | 22.00 | 21.76 | 0.989 [0.984-1.005] | 0.7 % |
| view r32, 4 workers | 34.51 | 34.17 | 0.990 [0.985-0.991] | 0.3 % |
| bulk r32, 1 worker | 20.10 | 19.88 | 0.989 [0.987-0.990] | 0.8 % |
| bulk r32, 4 workers | 28.21 | 27.81 | 0.987 [0.986-0.987] | 0.7 % |

Three of the four cells beat their noise band with the same direction in every block:
1.0-1.3 % less CPU per chunk. The view 1-worker median is also below 1 (0.989) but its
block directions differ, so it counts as within noise, not as a win. Nothing regresses
beyond the band in CPU, wall or peak RSS (RSS ratios 0.996-1.004), the chunk sets are
identical across variants and the bulk squares are complete (4,225/4,225 full chunks).

### Dropped: precomputed zoom row terms (commit `b60c6b19`, reverted in `1e2f4715`)

Idea: each `ColumnZoom` cell-Y row caches, per x/z cell, `square(dx + fiddle_x)`,
`square(dz + fiddle_z)` and `fiddle_y`, so a block only squares and adds the Y term. The
expression order stays the fiddled distance's (`z + y + x`), so the f64 results are bit
for bit the old ones (the zoom unit test and the worldgen goldens pass). Its incremental
A/B against the kept search, same kit and cells:

| Cell | Base ms/chunk | Candidate ms/chunk | Candidate / base | Noise band |
|---|---:|---:|---:|---:|
| view r32, 1 worker | 21.57 | 21.95 | 1.001 [0.996-1.021] | 1.5 % |
| view r32, 4 workers | 34.08 | 33.78 | 0.990 [0.984-0.992] | 0.4 % |
| bulk r32, 1 worker | 19.81 | 20.05 | 1.012 [1.008-1.012] | 0.3 % |
| bulk r32, 4 workers | 27.78 | 27.55 | 0.995 [0.991-0.996] | 0.5 % |

Dropped: two cells win (0.5-1.0 %) but bulk 1-worker regresses 1.2 % beyond its band, and
the decision rule keeps nothing that regresses beyond noise in any cell. The commit is
reverted on the branch; no zoom change is kept.

What is left: climate noise sampling is now a larger share of the biome fill than the
search, and sharing it between neighbouring chunks was not attempted; the search keeps its
tree shape and hint.

## 2026-12-15 - Density culling (A3 cell certification, B1 hierarchical culling, B2 short-circuit)

Code under test: `perf/cull` from `integ/perf` at `23c8a468`, `plank-worldgen`'s density
sampler. No code was kept: the ceiling was measured first, as the task requires, and it is
small. The numbers come from temporary instrumentation (counters in the chunk fill and a
debug print of the sampler compiler's intervals, both reverted) run once in a cloud sandbox
on a 6-vCPU cloud VM; nothing is committed but this section.

### The optimistic ceiling: how much a cell-level decision could save

Per-block final density over 15 chunks (seeds 0, 1234567 and -4172144997902289642, five
positions each: (0,0), (5,5), (-27,-27), (40,69), (8,-45)), grouping blocks into cells and
sections and asking whether every block in the group has the same sign. This is the best
any exact certification could ever do, with perfect bounds:

| Group | All blocks solid | All blocks non-solid | Mixed |
|---|---:|---:|---:|
| 4x4x8 cell | 18.9-32.3 % | 54.6-73.2 % | 1.0-14.6 % |
| 8x8x8 (2x2 cells) | 17.2-30.7 % | 53.6-72.9 % | 2.1-21.4 % |
| 16x16x16 section | 4.2-25.0 % | 50.0-70.8 % | 4.2-41.7 % |

So 85-99 % of blocks sit in a same-sign 4x4x8 cell, and filling such cells without
per-block evaluation would be worth real CPU. The bounds available in the graph, however,
cannot certify the solid ones.

### The provable ceiling: what conservative bounds decide

Ranges the sampler compiler already derives (vanilla's `Interval`; printed by the temporary
instrumentation): `minecraft:overworld/caves/noodle` is [-0.1228, 64], the squeeze of the
interpolated terrain density is [-0.4583, 0.4583], and the final density is unbounded
([-inf, inf]) because the offset and jaggedness splines extend with their derivatives.
`final_density` is `min(squeeze(interpolated), noodle) + beardifier`.

For any cell, let the interpolated node's corner values bound it to `[cmin, cmax]` (the
interpolation is a sequence of convex combinations, so this is sound up to the accumulated
rounding, which a margin covers). Squeeze is monotone, so the final interval is
`[min(squeeze(cmin), -0.1228), min(squeeze(cmax), 64)] + beardifier`. The lower end is never
positive, at any granularity: a cell can never be certified solid, because the cave noodle
can always be negative there. The upper end is below zero only when every corner is
negative - i.e. only non-solid cells are certifiable. The interpolated node itself has
range [-inf, inf], so no region can be certified before its corners are evaluated, which is
where the cost is.

The non-solid certificate is also mostly worthless: below the aquifer's skip line the
exact density still feeds the aquifer's pressure test, and above it a negative density is
only sign-tested (the global fluid is returned), so at most the per-block interpolation of
those blocks could be skipped - the interpolation is 1.7 % of chunk CPU self time, and the
buffer writes remain. Plumbing the skip line and the target interpolated sampler into the
volume evaluator was not worth that.

### B2: bound-driven branch skipping

Measured with the public sampler API on the same four chunks and two seeds: `sloped_cheese`
crosses its 1.5625 range-choice threshold at 325-498 of the 1,225 corner samples of a
chunk, so the range choice's outside branch (the cave noises) is needed in every chunk;
`pillars` crosses its 0.03 threshold in seven of eight chunks (0-89 of 1,225 samples); and
the Y-gradient blend alphas take both 0 and 1 over the corner lattice by construction. No
whole-volume `range_choice` or `lerp` branch is therefore skippable, and a per-cell skip
would need the volume evaluator to run a branch on a masked sub-volume - a rewrite whose
cache semantics (a cache hit returns volume-path rounding, a recomputation value-path
rounding) is exactly what the exactness rules forbid. The already-short-circuited
`min`/`max` value samplers stay as they are.

What is left: the measured same-sign ceiling is high, so a future attempt needs tighter
per-cell noise bounds (a Lipschitz bound per octave, or evaluating a coarse grid and
validating it), not the compiler's global intervals.

## 2026-12-15 - Tick and network profile

Code under test: `perf/tick` from `integ/perf` at `bc3be4bc`, release build, every setting at
its default. Machine: a 6-vCPU Linux cloud VM (AMD EPYC 9J14, 3 cores with 2 SMT threads
each), the server pinned to a 4-logical-CPU budget and the bench client to the remaining
core.

Method and its limits:
- `perf` is not available in the measurement VM (no perf binary, unprivileged runner,
  `perf_event_paranoid=4`, no package install), so this profile uses the benchmark-only
  in-process sampler of the 2026-12-15 chunk CPU profile: pprof-rs at 199 Hz of process CPU
  time (`SIGPROF`/`ITIMER_PROF`), unwinding through frame pointers, behind a `profiler`
  feature of `plank-server`. `SIGUSR1` starts it and `SIGUSR2` writes the folded stacks, so
  each window brackets one workload. The patch is applied inside the VM only and never
  committed; the shipped binary has neither the feature nor the knob.
- Two workloads, both on the 4-CPU budget:
  - `mobs-2200`: the canonical Paper-written fixture with 2,200 mobs kept active by 25 bots
    (view 8, simulation 6), 120 s warm-up, then 120 s of the measured window sampled.
  - a 50-bot exploration: an explore plan on that fixture's terrain, 50 bots on a ring
    walking outward at sprint speed (view and simulation distance 10), sampled for 90 s from
    the moment the server was up, so the join and chunk-send burst and the first walk are in
    the window.
- `windows.tsv` of the raw data:

  | Window | Wall | Server CPU | Samples | Unique stacks |
  |---|---:|---:|---:|---:|
  | mobs-2200 | 120.5 s | 135.6 s | 25,752 | 1,971 |
  | explore, 50 bots | 90.5 s | 77.2 s | 15,025 | 2,216 |

- Thread split of the samples: mobs 83.8 % server thread and 16.2 % network IO; explore
  42.7 % generation workers, 33.7 % server thread, 21.2 % network IO and 2.1 % chunk IO.
- About 199 samples per CPU second, so shares down to about 0.5 % are meaningful. Self time
  has an interrupt sampler's skid, inlined functions are split by monomorphization, and a
  few percent land in the futex/scheduler paths of worker threads rather than in Plank
  code.
- Stage rows are a partition: each sample counts once, for the innermost frame whose crate,
  module or function name matches the stage, with generic helpers going to their nearest
  named ancestor. Locks/waits count only near the leaf (every worker stack ends in a
  scheduler frame, which is not work). The raw folded stacks, leaf files and per-thread
  counts are kept outside the repo.

Stage shares, explore / mobs:

| Stage | Explore | Mobs |
|---|---:|---:|
| World generation | 42.4 % | 0.0 % |
| Compression (zlib) | 17.1 % | 1.9 % |
| Block reads and collision (physics) | 1.9 % | 17.6 % |
| Level inputs (obstacle boxes, player facts) | 5.4 % | 15.6 % |
| Entity AI and pathing | 0.3 % | 15.5 % |
| Entity tracking and pairing | 3.8 % | 13.2 % |
| Chunk ticking and random ticks | 10.4 % | 0.7 % |
| Player and entity scans | 3.6 % | 6.1 % |
| Packet queue and broadcast | 1.7 % | 6.9 % |
| Network write and framing | 2.1 % | 4.3 % |
| Locks, waits and scheduler | 0.7 % | 4.8 % |
| Block updates | 0.0 % | 1.8 % |
| Light | 2.2 % | 0.0 % |
| Chunk send: encode | 0.5 % | 0.1 % |
| Allocation | 1.3 % | 1.0 % |
| I/O and storage | 1.4 % | 0.7 % |
| Other | 3.8 % | 8.8 % |

Top 25 functions by self time, `mobs-2200` (share of the window; context is the nearest
ancestor that names Plank code):

| Share | Function | Context |
|---:|---|---|
| 6.9 % | `is_some<RemovalReason>` | `is_alive` inside `building_entity_boxes` |
| 6.8 % | `{closure#0}` | `RefCell<HashMap<(&str, &str), Tag>>::try_with` |
| 6.6 % | `eq` | `eq<i32, i32>` for `entity::store::Slot` lookups |
| 5.1 % | `syscall` | futex waits and wakes of the worker threads |
| 3.5 % | `copied<u32>` | section block-state iteration (`for_each_chunk_state`) |
| 2.7 % | `locate` | `BitStorage` in `physics::inside` block scans |
| 2.5 % | `trailing_zeros` | hashbrown find in the entity store |
| 2.5 % | `non_null<Global>` | `WrappedGoal` allocation in the goal selector |
| 2.2 % | `malloc` | `TextComponent` construction |
| 2.2 % | `eq<u8>` | block-state comparisons |
| 2.2 % | `bounding_box` | `Entity::bounding_box` in the obstacle list |
| 1.9 % | `__libc_realloc` | menu/equipment growth |
| 1.9 % | `cfree` | dropping queued packets in the writer |
| 1.7 % | `copy_nonoverlapping<u8>` | tag map lookups |
| 1.6 % | `any<[f64]>` | `has_large_collision_shape` |
| 1.5 % | `tracked` | tracking tick |
| 1.4 % | `write<Outbound>` | flume send to the writer task |
| 1.3 % | `spec_eq<usize>` | tag lookups |
| 1.0 % | `overflowing_add` | `for_each_chunk_state` index arithmetic |
| 0.9 % | `tick` | `server_ai_step` |
| 0.8 % | `equal_same_length<i32>` | entity store keys |
| 0.8 % | `compare<u8>` | registry binary search |
| 0.8 % | `copy_nonoverlapping<[f64]>` | entity boxes |
| 0.7 % | `equal_same_length<u8>` | tag map keys |
| 0.7 % | `tick_selectors` | goal selector |

Top 25 functions by self time, 50-bot exploration:

| Share | Function | Context |
|---:|---|---|
| 6.9 % | `as_slice<u16>` | section block-state reads |
| 5.7 % | `longest_match_help<false>` | zlib in the writer task |
| 3.2 % | `substance` | aquifer in terrain generation |
| 2.6 % | `fizzle_matches` | zlib in the writer task |
| 2.4 % | `__libc_realloc` | writer task buffers |
| 2.3 % | `evaluate_rule` | surface rules |
| 2.3 % | `block_biome` | biome zoom in the surface pass |
| 2.3 % | `as_ref<ArcInner<Section>>` | section access |
| 2.0 % | `malloc` | chunk worker reads |
| 1.8 % | `eq<u8>` | block-state comparisons |
| 1.7 % | `spec_eq<u8>` | zlib input compares |
| 1.6 % | `copied<u32>` | section block-state iteration |
| 1.6 % | `eq` | `eq<ChunkPos, ChunkPos>` chunk lookups |
| 1.5 % | `insert_string` | zlib in the writer task |
| 1.4 % | `{closure#0}` | `building_entity_boxes` |
| 1.4 % | `tally_dist` | zlib in the writer task |
| 1.3 % | `get` | section palette get |
| 1.3 % | `add_to_volume_with` | noise volume fill |
| 1.3 % | `cfree` | dropping `LevelBlocks` |
| 1.3 % | `volume` | density sampler volume |
| 1.3 % | `evaluate_ore_vein` | ore veins |
| 1.1 % | `value` | density sampler value |
| 1.0 % | `visit` | climate parameter search |
| 1.0 % | `syscall` | futex/socket syscalls |
| 1.0 % | `lerp` | noise interpolation |

What it says:
- The many-players window is generation-bound: 42.4 % world generation (the 50 bots walk
  into fresh terrain), 17.1 % zlib compression in the connection writer tasks, 10.4 %
  chunk ticking and random ticks, then 5.4 % level inputs, 3.8 % entity tracking and 3.6 %
  player and entity scans.
- The mobs window has no generation and almost no chunk sending: 17.6 % block reads and
  collision, 15.6 % level inputs, 15.5 % AI and pathing, 13.2 % entity tracking, 6.9 %
  packet queueing, 4.3 % network writes and 1.9 % compression.
- Ranked candidates and their ceilings (the share of the window's CPU the idea could remove
  if it removed the whole stage):
  1. Shared compressed frames (B9), ceiling 17.1 % of the many-players window (1.9 % of
     mobs): every connection compresses the same chunk packet again, and the window's top
     self functions are all zlib internals (`longest_match_help` 5.7 %, `fizzle_matches`
     2.6 %, `insert_string` 1.5 %, `tally_dist` 1.4 %). The compression threshold is a
     server setting, so the framed bytes are identical for every client; only the
     per-connection cipher differs.
  2. Level inputs per accepted move, ceiling 15.6 % of mobs (5.4 % of explore):
     `building_entity_boxes` is 14.2 % inclusive - the store's 2,200 entities are filtered
     and boxed again for every `level_blocks()`, three times per move packet (exhaustion,
     fluid state, fall damage) - and `player_facts` alone is 5.1 %.
  3. Entity tracking pairing, ceiling 13.2 % of mobs (3.8 % of explore): `update_viewers`
     walks every tracked entity for every player each tick (O(entities x players)) and
     `send_changes` is 5.3 %.
  4. Block reads in mob physics, ceiling 17.6 % of mobs: `for_each_chunk_state` is 11.2 %
     inclusive; each read hashes a `ChunkPos` (`eq` 6.6 % self in mobs) and walks a section
     palette (`locate` 2.7 %).
  5. The entity store index, ceiling about 8 % of mobs: `find<(i32, Slot)>` 3.3 % and
     `trailing_zeros` 2.5 % - a BTreeSet of slots walked per collision query.
  6. Random ticks and chunk ticking, ceiling 10.4 % of explore: simulation distance 10 over
     50 players.
  7. Packet queueing, ceiling 6.9 % of mobs: flume sends to the writer tasks
     (`write<Outbound>` 1.4 % self plus the locks and allocations around it).
  8. Chunk packet encode cache (A6), ceiling 0.5 % of explore and 0.1 % of mobs:
     `encode_chunk` is not a hot path at these player counts - compression is 30 to 50
     times more expensive per chunk - so the cache is not worth its memory. DROPPED.
- The candidate the profile supports is 1: the compressed chunk frame is pure zlib work
  repeated once per receiving player, it is the largest tick/network stage of the
  many-players window, and sharing it changes no byte on the wire.
## 2026-12-15 - Surface rules

Code under test: `perf/surface` (from `integ/perf`), the surface rule interpreter and ore
veins of `plank-worldgen` plus the block state predicates it calls. The 2026-12-15 chunk CPU
profile put the surface rules at 8-9 % of chunk CPU (`SurfaceGenerator::evaluate_ore_vein`
3.7 % self, `apply_with` 2.6 %, `block_biome` 2.1 %, `evaluate_condition` 1.4 %), and 38-42 %
of the samples had the pass on their stack once the block writes it triggers are counted
with it. The folded stacks showed the ore vein lookups, the biome zoom's linear congruential
hashes (one row of four cells per column per cell Y), the per-block stored-biome reads and
the recursive rule walk as the big self-time groups.

### Kept: five changes (one commit each)

- `cad752ef` **Skip ore veins where the density row is non-positive.** The prefilled density
  volume records the y interval that holds every value above zero (NaN counts as possibly
  positive); outside it the vein returns before its random draws and before reading the
  richness. The richness volume is cut above that row: a prefix of the pass volume, so every
  interpolated value is identical.
- `8bc5b138` **Dense air and fluid state tables.** `is_air`/`has_fluid` are per-block calls in
  the terrain and surface loops; they now read one flag byte per state instead of block
  lookups and property string comparisons. The tables are built once from the same rules.
- `c047ded6` **Biome read caches.** The zoom hashes a row of four cells once per pass instead
  of once per column (neighbouring columns read the same parent cells), and a column resolves
  each quart cell's biome once instead of once per block, so the palette read and the
  neighbouring-chunk resolver run per cell, not per block.
- `783f1ab6` **Flat rule program.** The rule tree is flattened once into a linear list of
  steps (a sequence is its children in a row, a condition's false branch jumps past its
  child), with conditions and ore veins in side tables: a block's walk is a loop over a
  slice instead of a recursive walk through `Arc`s, and the vein samples are indexed
  directly.
- `d559dab0` **Sample ore densities only where they can be positive.** The density volume is
  cut at the last row a conservative Y-range analysis of the sampler can be positive in
  (a `range_choice` on the Y gradient with a non-positive outside branch proves its rows
  out), and the richness follows the scanned extent. The analysis never narrows a value it
  cannot prove: anything else keeps its full range.

No measured candidate was dropped: the five were measured as one bundle (below) and every
cell wins beyond its noise band.

Measured with the shared server-level A/B kit (3 blocks, duplicate baseline, no Paper), CPU
per chunk in ms, median [min-max] of the within-block candidate/base ratio:

| Cell | Base | Candidate | Candidate / base | Noise band |
|---|---:|---:|---:|---:|
| view r32, 1 worker | 20.93 | 20.14 | 0.962 [0.962-0.978] | 1.3 % |
| view r32, 4 workers | 33.33 | 30.53 | 0.920 [0.915-0.921] | 0.6 % |
| bulk r32, 1 worker | 19.37 | 18.66 | 0.963 [0.961-0.963] | 0.4 % |
| bulk r32, 4 workers | 27.35 | 25.14 | 0.923 [0.918-0.927] | 0.4 % |

Every cell is beyond its noise band with the same direction in every block: 3.7-8 % less
CPU per chunk. Wall time follows CPU (0.961, 0.917, 0.962, 0.917). Peak RSS is flat
(1.000, 1.000, 1.001, 1.002 against bands of 0.2-0.4 %). Chunk sets are identical across
variants and every coordinate of the 65x65 bulk square is `minecraft:full` with no extras.

Exactness: no golden was regenerated.
- The flat program is asserted equal to the recursive tree evaluator at every block of the
  differential chunks (unit test).
- The ore extent is checked against the full volume: every prefilled prefix value equals
  the full-volume value and every truly positive row is inside the cut extent; a
  test-only switch runs the pass with the shortcut off and compares the whole chunk.
- The zoom caches are checked against `zoomed_cell` for many columns, including negative
  coordinates and repeated/upward reads.
- The workspace suite passes: 7,357 tests (16 skipped), the worldgen goldens for seeds
  0 and 1234567 in all three dimensions included.

## 2026-12-15 - Chunk CPU profile after the first batch

Re-run of the chunk CPU sampling profile above on the integrated tree after the first batch
of phase-2 work. Code under test: `integ/perf` at `6b70c5b0`, seed 1234567, structures on,
fresh normal worlds. Same machine class (a 6-vCPU Linux VM, AMD EPYC 9J14, 3 cores with 2 SMT
threads each), same cells and the same tooling as the first profile: the benchmark-only
in-process sampler (pprof-rs, 199 Hz of process CPU time, frame pointers, `SIGUSR1`/`SIGUSR2`
windows), radius-32 pregeneration with 1 and 4 workers and a cold view join at radius 32.
Between the two profiles the tree gained the aquifer flat grid, the batched section writes,
fat LTO with one codegen unit, the bounded biome search and the surface-rule program;
density reuse (A1) was already in place and density culling was measured and dropped. Raw
folded stacks, logs and the per-cell analysis are kept outside the repository.

### Cell cost

| Cell | Chunks | Wall s (old -> new) | Server CPU s (old -> new) | CPU per chunk ms (old -> new) | Ratio | Samples (old -> new) |
|---|---|---|---|---|---|---|
| pregen r32, 1 worker | 4,225 | 95.1 -> 78.9 | 98.3 -> 81.8 | 23.3 -> 19.4 | 0.832 | 19,272 -> 16,120 |
| pregen r32, 4 workers | 4,225 | 30.7 -> 24.1 | 109.8 -> 89.2 | 26.0 -> 21.1 | 0.812 | 21,304 -> 17,519 |
| cold view r32, 1 worker | 3,725 | 87.6 -> 71.7 | 101.1 -> 83.8 | 27.1 -> 22.5 | 0.829 | 19,527 -> 16,230 |

17 % less CPU per chunk at one worker, 19 % at four workers and 17 % in the view. This is a
profile window, not a matched A/B (different VMs, one run each), so it is the direction and the
size of the per-change A/Bs above, not a new proof of any single one of them; the run-to-run
noise bands of those A/Bs were 0.1-1.7 %, far below 17 %.

Thread split: pregen 1 worker 96.9 % in the single pregen thread and 3.1 % chunk IO; pregen 4
workers 33.7 / 30.2 / 18.0 / 15.3 % over the four pregen threads and 2.8 % chunk IO (still
uneven, the same scheduling tail); the view 89.4 % generation worker, 5.5 % server thread,
3.5 % chunk IO and 1.6 % network IO.

### Stage shares

The same partition as the first profile (each sample counts once, for the innermost matching
stage), old % / new % side by side:

| Stage | w1 old | w1 new | w4 old | w4 new | view old | view new |
|---|---:|---:|---:|---:|---:|---:|
| Column fill, block writes (sections, palette, bit storage) | 24.4 | 20.2 | 27.0 | 21.5 | 27.3 | 21.8 |
| Biome fill (multi-noise search, climate distance, biome zoom) | 11.9 | 12.6 | 14.6 | 15.5 | 11.1 | 13.4 |
| Aquifer | 10.7 | 0.6 | 12.7 | 4.1 | 11.2 | 6.8 |
| Features/decoration | 10.8 | 13.0 | 8.6 | 10.1 | 6.5 | 7.6 |
| Surface rules | 8.8 | 8.1 | 8.8 | 8.9 | 7.9 | 9.0 |
| Noise volumes | 9.1 | 19.1 | 6.8 | 7.1 | 9.6 | 10.4 |
| Rest of the density graph (sampler, squeeze, cache) | 7.4 | 7.5 | 5.8 | 8.6 | 7.7 | 7.9 |
| Allocation/free | 3.6 | 5.5 | 2.2 | 4.6 | 2.9 | 3.5 |
| Structure starts/references | 2.9 | 3.8 | 3.4 | 4.2 | 3.9 | 4.6 |
| Other worldgen | 2.3 | 1.3 | 3.7 | 5.5 | 2.2 | 1.3 |
| Light engine | 2.0 | 2.2 | 2.0 | 3.4 | 0.5 | 0.8 |
| Serialization/compression/region IO | 1.8 | 2.0 | 1.3 | 1.8 | 2.7 | 4.0 |
| Interpolation | 1.8 | 1.6 | 1.2 | 1.7 | 1.8 | 2.8 |
| Carvers | 1.0 | 1.8 | 1.0 | 1.9 | 1.7 | 1.2 |
| Storage/other | 0.9 | 0.2 | 0.3 | 0.2 | 1.1 | 2.0 |
| Locks/waits/idle | 0.4 | 0.1 | 0.3 | 0.4 | 0.3 | 0.4 |
| Heightmaps | 0.4 | 0.3 | 0.5 | 0.5 | 0.2 | 0.4 |
| Network encode | 0.0 | 0.0 | 0.0 | 0.0 | 0.1 | 0.1 |
| Chunk pipeline/dispatch | 0.0 | 0.0 | 0.0 | 0.0 | 1.3 | 2.0 |

Read the rows with inlining in mind. The partition is by leaf symbol, and fat LTO with one
codegen unit inlines many small helpers into their callers, so a name can move between stages
without the work moving: `i64::wrapping_add` (4.3 % of the first profile) no longer appears as
a leaf, its samples now attributed to its inlined callers, and `NoiseAquifer::substance` is
mostly inside `ChunkNoise::compute_substance`, which is why the aquifer row falls to 0.6 % at
one worker while `compute_substance` is still 7.6 % inclusive. The kept changes also genuinely
removed work (`u32::is_power_of_two` is gone from the top leaves, and the aquifer group - any
aquifer frame - dropped from 12.3 % to 2.6 % inclusive at one worker). The
cell CPU per chunk is the number to trust for "how much"; the rows are for "where next".

### Top 25 functions by self time, pregen r32, 1 worker

| Share | Function |
|---|---|
| 7.3 % | `SurfaceGenerator::evaluate_condition` |
| 5.9 % | `ChunkNoise::compute_substance` |
| 3.8 % | `biome_zoom::pick_cell_rows` |
| 3.8 % | `feature::underground::do_place_ore` |
| 3.3 % | `NoiseGenerator::fill_with` (closure) |
| 2.7 % | `SurfaceGenerator::block_biome` |
| 2.6 % | `<[u8] as SliceIndex>::get` |
| 2.4 % | `GradientNoise::add_to_volume_with` (SmearedPerlin) |
| 2.3 % | `rotate_left::<u64>` |
| 2.2 % | `Result<u16, TryFromIntError>::unwrap_or_default` |
| 2.1 % | `Sampler::value` |
| 2.1 % | `Beardifier::sample_unchecked` |
| 2.1 % | `noise::lerp` |
| 2.0 % | `BitStorage::get` |
| 1.9 % | `feature::underground::place_ore` |
| 1.8 % | `f64::sin` |
| 1.7 % | `Sampler::volume` |
| 1.7 % | `climate::parameter_distance` |
| 1.6 % | `GradientNoise::add_to_volume_with` (Perlin) |
| 1.2 % | `LightLayer::get_index` |
| 1.2 % | `BitStorage::locate` |
| 1.1 % | `climate::RTreeNode::visit` |
| 1.0 % | `cfree` |
| 1.0 % | `<[u8]>::equal_same_length` |
| 1.0 % | `PalettedContainer::set` |

The other cells reorder this list. Pregen 4 workers puts the batched write path first
(`SliceIndex<[Operation]>::get` 3.8 %, `PalettedContainer::set_many` 2.6 %,
`[u32]::split_at_unchecked` 3.5 %, `BitStorage::get` 2.1 %) with `NoiseAquifer::substance`
3.8 % and the biome zoom at 2.6 / 2.2 %; the view puts `evaluate_condition` first (8.2 %),
then `AquiferCell` slice indexing (6.1 %, the flat grid's index), `noise::lerp` (5.3 %),
`pick_cell_rows` (4.1 %), the `BlockWriteBatch::record` filter (3.8 %) and
`ColumnBiomes::get` (2.8 %).

### What is left, re-ranked

Ceilings are the share of chunk CPU the idea could remove if it removed its whole measured
group (innermost-match stage, or the named inclusive frame where inlining breaks the stage).
They are upper bounds, not expected wins.

| Rank | Candidate | Ceiling w1 / w4 / view | Why it moved |
|---|---|---|---|
| 1 | Noise octaves, SIMD across X/Z lanes (B4) | 25.3 / 22.8 / 27.8 % inclusive `NoiseGenerator::fill`; about 10 % self in the octave loop (`GradientNoise`, `lerp`, `fill_with`) | The largest density-graph group in every cell and untouched by the batch; `Sampler::volume` and `interpolate_blocks` are still 13-20 % and 6-10 % inclusive, so the volume path around it is also in scope. |
| 2 | Remaining section/palette write path | 20.2 / 21.5 / 21.8 % | Still the most stable large stage after a 4-6 % A/B win. The batched write landed, but `set_many`, `BitStorage::get`/`locate`, `BlockWriteBatch::record`/`apply` and `PalettedContainer::set` remain the top write leaves. |
| 3 | Biome fill: climate sampling and zoom | 12.6 / 15.5 / 13.4 % | The bounded search was kept, but the stage grew as a share: `pick_cell_rows` 3.8-4.1 % self, climate search 6.1-8.1 % inclusive, `ColumnBiomes::get` 2.8-3.0 %, `parameter_distance` 1.7-2.4 %. Sharing climate noise between neighbouring chunks was never attempted. |
| 4 | Features/decoration | 13.0 / 10.1 / 7.6 % | Ore placement dominates (`do_place_ore` 3.8 % plus `place_ore` 1.9 % self at one worker; 14 % inclusive at one worker, 9 % at four), so per-chunk placement and structure-start caching are the ideas. |
| 5 | Surface rules | 8.1 / 8.9 / 9.0 % | `evaluate_condition` is now the single largest self function (7.3-8.2 %) and `block_biome` 2.7 %; the flat program is in place, the per-block condition walk is not cheap yet. |
| 6 | Aquifer | 7.6 / 7.3 / 8.0 % inclusive `compute_substance` (6.1 % `AquiferCell` index self in the view) | The flat grid is kept and the hash map is gone from the cells, but `substance` still walks 12 offsets per block; the surface-level `HashMap` was already dropped as within noise. |
| 7 | Serialization/compression/region IO | 2.0 / 1.8 / 4.0 % | B9; the view pays most (4 %), pregeneration least. |
| 8 | Light engine | 2.2 / 3.4 / 0.8 % | B6; small everywhere and smallest in the view. |

Allocation/free (5.5 / 4.6 / 3.5 %) is not ranked: buffer reuse is its only idea and the
temporary-density-storage experiment was already dropped. Beardifier (2.1 % self at one
worker), carvers (1.2-1.9 %) and heightmaps (0.5 % or less) stay low.
## 2026-12-15 - Features and structures

Decoration and structure work after the chunk CPU sampling profile above (rank 6: features
6.5-10.8 % of chunk CPU, structure starts/references 2.9-3.9 %). Code under test:
`perf/features` (merged with `integ/perf` at `1fc7eb13`), release build. The profile's
folded stacks put ore placement at 12.4 % of CPU in pregen-1-worker (10.9 % inside
`do_place_ore`, 3.2 % in its rule matching, 1.4 % in `Mth.sin`) and the start cache lookups
at 1.2-2.0 %; the changes below remove repeated work there, never a random draw or a write.

Kept, one commit each:

| Commit | Change |
|---|---|
| `e2ee36f6` | Ore rule tags are resolved once into a block-index bitset (`RuleTest::Tag`) instead of a registry lookup, string hash and linear id scan per tested block; `RuleTest::Block` keeps its target's index. |
| `02c06f63` | Ore placement reuses a visited-position bitset and vein data buffer from the `FeatureLevel` instead of allocating two vectors per ore, runs plain bounded loops instead of inclusive-range iterators, and checks the build height once per row. |
| `c38c10fe` | `StartCache::starts` clones only the inner start `Arc` on a cache hit (the outer cell `Arc` stays in the map), halving the reference-count traffic of the hundreds of lookups per chunk's `References`. |
| `049c35ce` | `Block::with_property` / `Block::property_of` compute a state's property answer from its packed indices without the temporary `Vec`s tree decoration allocated per placed leaf and trunk block. |
| `a5ef3c8a` | `possible_biomes_around` reads a single-valued biome palette once per section instead of 64 times and fills one set for the nine chunks instead of building and merging nine. |
| `828b70eb` | `Mth.sin`'s 65,536-entry table is built once and indexed, instead of evaluating libm `sin` on every ore vein index. |
| `a9f2954e` | `PlacedFeature::place_checked` reuses its depth-first stack and output vector from the `FeatureLevel`, and `FeatureLevel::biome` keeps the last (position, biome): the Biome modifier asks for the same origin once per placed feature of a chunk. |

Measurement with the shared A/B kit (`--dup rerun --blocks 3 --no-paper`, 3 matched blocks,
one fresh 6-vCPU VM per block, 4-logical-CPU server budget, seed 1234567, structures on,
fresh world): `cand / base` CPU per chunk, median [min-max] over the blocks.

| Cell | Base ms/chunk | Candidate ms/chunk | Candidate / base | Noise band |
|---|---:|---:|---:|---:|
| view r32, 1 worker | 19.85 | 19.24 | 0.969 [0.962-0.986] | 1.2 % |
| view r32, 4 workers | 29.96 | 28.76 | 0.961 [0.960-0.963] | 0.2 % |
| bulk r32, 1 worker | 18.36 | 17.31 | 0.945 [0.942-0.945] | 0.5 % |
| bulk r32, 4 workers | 24.68 | 23.59 | 0.955 [0.951-0.958] | 0.3 % |

Every cell wins in the same direction in every block and beyond its noise band (3.1-5.5 %
less CPU per chunk); wall time follows (0.942-0.963) and peak RSS stays within noise
(ratios 0.998-1.006 against bands of 0.2-0.7 %). The view chunk sets are identical across
variants and the bulk square is fully covered (4225/4225 `minecraft:full`, no extras) in
every block. The duplicate baseline's own ratios are 1.000-1.008 (the 1.2 % view-1-worker
band is one block's duplicate outlier).

Exactness: the official-jar decoration goldens (blocks, heightmaps, post-processing, ticks,
block entities), the structure decoration and entity goldens and the whole `plank-worldgen`
suite pass (305 tests); new unit tests compare the tag bitset with `registry_tag` for every
block state, the block rule with the old index comparison, the sine table with the direct
sine, and the property helpers with the allocating forms. The workspace suite passes
(7,370 tests, 16 skipped) and no golden was regenerated.

Dropped: none this round - every change in the branch is part of the measured set, so there
is no separately measured rejection to report. The per-change shares above come from the
sampling profile; the A/B measured the branch as a whole.

## 2026-12-15 - Cumulative result of the first perf batches

One direct A/B of the whole chunk-generation work so far, with Paper measured in the same
run: start = `integ/perf` `5f88a89a` (the start of the perf work), now = `perf/cumul`
`fcce4dad` (the integrated perf tree), Paper 26.3 build 259 on Temurin 25.0.5.1 with
Aikar's flags and a fixed 6 GiB heap, pregenerating with Chunky 1.5.120.

The start baseline carries the benchmark-only worldlab instrumentation: `5f88a89a`
predates `dae18567` (first-arrival time and 65x65 square coverage in the chunkgen
results), so the analysis would have no first-arrival or coverage figures for it. It was
measured from a temporary branch `perf/cumul-base` = `5f88a89a` + `dae18567` only
(cherry-picked; it changes `crates/plank-worldlab/src/chunkgen.rs`, the server crates are
unchanged). The duplicate baseline is the same Plank binary run a second time (A/A).

`integ/perf` has since moved to `1d9be33b` and was merged (fast-forward) into the branch
after this run; it changes only docs and one testkit test, no production or worldlab code,
so these numbers describe the merged branch too.

Method: the shared server-level A/B kit, 3 matched blocks, one fresh, isolated 6-vCPU /
16 GiB cloud VM per block (AMD EPYC 9J14, 3 cores with 2 SMT threads each), the server on
a 4-logical-CPU budget and the bench client on its own core, the cell and variant order
rotated per block, no two servers of a block running at once. Fresh normal world per run,
seed 1234567, structures on, view distance 32, simulation distance 10, spawn protection 0,
Paper's chunk send/load/generate rate limits off. Cells: `view` is one cold join at radius
32 (3725 chunks received by every variant) and `bulk` is the 65x65 = 4225-chunk square
around spawn, each with 1 and 4 generation workers (benchmark-only
`PLANK_BENCH_GEN_WORKERS` for Plank, `chunk-system.worker-threads` for Paper). Metric: the
server process's user+system CPU over the measured window per required chunk. Ratios are
paired inside a block; an entry is the median [min-max] over the 3 blocks and the noise
band is the largest |duplicate/start - 1| over them.

### CPU per generated chunk

| Cell | Start ms/chunk | Now ms/chunk | Paper ms/chunk | Now / start | Now / Paper | Noise band |
|---|---:|---:|---:|---:|---:|---:|
| view r32, 1 worker | 24.80 [24.52-25.36] | 19.39 [19.33-20.24] | 33.12 [33.06-35.97] | 0.788 [0.782-0.798] | 0.584 [0.563-0.587] | 1.0 % |
| view r32, 4 workers | 38.99 [38.90-39.15] | 28.91 [28.82-29.30] | 43.02 [42.56-44.14] | 0.743 [0.739-0.748] | 0.670 [0.664-0.679] | 0.3 % |
| bulk r32, 1 worker | 22.38 [22.30-22.71] | 17.31 [17.29-17.62] | 23.68 [23.33-24.68] | 0.775 [0.774-0.776] | 0.731 [0.714-0.741] | 0.1 % |
| bulk r32, 4 workers | 31.83 [31.76-32.34] | 23.70 [23.56-23.79] | 33.51 [32.84-34.19] | 0.742 [0.736-0.745] | 0.707 [0.696-0.717] | 1.5 % |

All four cells are beyond their noise band with the same direction in every block: 21 %
less CPU per chunk at view/1 and 26 % at view/4 and bulk/4 (0.788, 0.743, 0.775, 0.742).
The start tree was already cheaper than Paper (0.740, 0.906, 0.945, 0.950 of Paper's CPU
per chunk); now is 0.584-0.731 of it, 27-42 % less. The duplicate baseline's own CPU
ratios are 1.002 [0.995-1.010], 0.999 [0.997-1.003], 0.999 [0.999-1.000] and 0.992
[0.985-0.997], which are the bands above.

### Wall, peak RSS and first arrival

Wall time in seconds (view: to the last chunk; bulk: the whole run):

| Cell | Start wall | Now wall | Paper wall | Now / start | Now / Paper |
|---|---:|---:|---:|---:|---:|
| view r32, 1 worker | 74.2 [73.8-75.5] | 56.7 [56.3-58.7] | 68.0 [67.4-71.7] | 0.768 [0.758-0.777] | 0.827 [0.818-0.841] |
| view r32, 4 workers | 33.0 [33.0-33.2] | 24.6 [24.5-25.0] | 37.8 [37.4-38.8] | 0.745 [0.744-0.751] | 0.649 [0.642-0.657] |
| bulk r32, 1 worker | 91.6 [91.3-93.0] | 70.4 [70.3-71.7] | 68.4 [68.3-71.0] | 0.770 [0.769-0.771] | 1.030 [1.010-1.030] |
| bulk r32, 4 workers | 37.3 [37.0-37.6] | 27.8 [27.5-28.1] | 35.5 [34.9-36.3] | 0.746 [0.743-0.749] | 0.782 [0.774-0.788] |

Wall follows CPU against the start (0.745-0.770). Paper is faster than now in the bulk/1
wall (68.4 against 70.4 s) while spending more CPU per chunk (23.68 against 17.31 ms), as
in the baseline section; in the view Paper is slower than now at both worker counts (68.0
against 56.7 s, 37.8 against 24.6 s).

Peak RSS in MiB:

| Cell | Start RSS | Now RSS | Paper RSS | Now / start | Now / Paper | Noise band |
|---|---:|---:|---:|---:|---:|---:|
| view r32, 1 worker | 579 [574-600] | 578 [577-602] | 6,846 [6,800-6,880] | 1.004 [0.999-1.006] | 0.085 [0.084-0.088] | 0.4 % |
| view r32, 4 workers | 610 [610-633] | 607 [606-629] | 6,786 [6,779-6,787] | 0.994 [0.993-0.996] | 0.089 [0.089-0.093] | 0.2 % |
| bulk r32, 1 worker | 350 [349-373] | 344 [344-367] | 6,861 [6,831-6,908] | 0.984 [0.984-0.986] | 0.050 [0.050-0.053] | 0.2 % |
| bulk r32, 4 workers | 508 [499-508] | 503 [502-503] | 6,778 [6,776-6,788] | 0.991 [0.990-1.006] | 0.074 [0.074-0.074] | 1.8 % |

Peak RSS is flat between start and now (0.984-1.004; the view/1 median sits at its 0.4 %
band edge) and 5-9 % of Paper's, whose figure is mostly its fixed, pre-touched heap.

First chunk arrival, view cells only:

| Cell | Start first s | Now first s | Paper first s | Now / start | Now / Paper | Noise band |
|---|---:|---:|---:|---:|---:|---:|
| view r32, 1 worker | 2.11 [2.11-2.18] | 1.67 [1.64-1.68] | 3.19 [3.04-3.46] | 0.773 [0.764-0.797] | 0.526 [0.481-0.538] | 2.0 % |
| view r32, 4 workers | 1.06 [1.06-1.08] | 0.82 [0.80-0.87] | 2.54 [2.46-2.56] | 0.771 [0.755-0.806] | 0.322 [0.313-0.352] | 5.2 % |

Now delivers the first view chunk 23 % earlier than the start at both worker counts, and
in 0.526 / 0.322 of Paper's time. Half-arrival follows (0.767 [0.764-0.768] at 1 worker,
0.746 [0.744-0.750] at 4).

### Bulk coverage and chunk sets

After flush and stop every coordinate of the inclusive 65x65 square was
`minecraft:full` in all 24 bulk runs (start, duplicate, now and Paper, both worker counts,
3 blocks): 4225/4225 each, 0 missing, 0 FULL chunks outside the square. Paper's region
files also hold chunks in `biomes`, `initialize_light`, `structure_starts` and `terrain`,
all outside the counted square. The view chunk sets are identical across variants in
every block. The analysis reported no coverage, completeness or result problems.

### What this does not measure

- It is not a profile: it says what a chunk costs, not where the time goes.
- Only chunk generation: tick time, mobs, redstone, exploration, memory with players and
  network bandwidth are the `bench/v1-vanilla` scenarios.
- One client, one connection: one cold join at radius 32, no re-joins and no many-player
  load.
- Not a content differential: coverage only checks the stored `full` status; blocks,
  biomes, heightmaps, light and entities are covered by the worldgen goldens and the
  Paper differential suites, not here.
- Not JIT-free: Paper's short windows include interpreter and C2 warm-up; the A/A row is
  what makes the comparison honest.
- Not repeatable across VM generations: absolute times move between VMs; only the
  within-block ratios and the A/A band carry over.
- The start-to-now delta is the integrated tree's, not one branch's: the candidate
  includes every perf batch merged into `integ/perf` by `fcce4dad` plus the feature merges
  that came with it.

## 2026-12-15 - Noise SIMD

Code under test: `perf/simd` from `integ/perf` at `1d9be33b` (candidate `d3492602`,
merged as `f5d4e418`). Nothing is kept: the server A/B regressed beyond the noise band in
every cell even though the octave kernel alone is faster, so the numbers are recorded here
for a future attempt.

### What was built

`GradientNoise::add_to_volume_with` (the hottest noise path: `NoiseGenerator::fill` is
25.3 / 22.8 / 27.8 % inclusive in the re-profile above) got an AVX2 kernel on x86-64,
runtime-detected with `is_x86_feature_detected!`, with the scalar loop kept as the
fallback and the oracle. Eight consecutive Y samples of one column run per vector, one
lane per sample, each lane performing the scalar operations in the same order: separate
multiplies and adds (no FMA intrinsics, no reassociation), the same `f32` lerp3 tree, the
same amplitude accumulate. When the eight lanes share a lattice Y the cell gradients are
computed once and broadcast, mirroring the scalar floor cache; when they do not, every
lane hashes its own lattice corners. The per-Y lattice (floor, smoothstep, fudge) is
computed once per volume and shared by both paths, so the floor and narrowing semantics
are identical by construction.

Exactness was proven before measuring:
- a unit property test over 2,000 random volumes: random permutation tables and offsets,
  Y sizes 1..=49 and X/Z sizes 1..=17, block steps 1..=16, farlands coordinates around
  +/-2^25, zero, negative and extreme scales and amplitudes, random buffer contents;
- a full-settings test that generates overworld, nether and end chunks at seeds 0 and
  1234567 (plus a farlands chunk) through the production dispatch and through the forced
  scalar path and compares every section (blocks, biomes, light);
- the `plank-worldgen` suite: 308 tests passed, worldgen goldens included.

### Numbers

Kernel alone, on a real 5x49x5 cell volume at steps 4/8/4 (a temporary ignored timing
test, release, on a 6-vCPU cloud VM; each variant run twice, A/A 1.000): candidate /
scalar CPU time of the octave loop, 3-octave parity stack 0.476, 8-octave parity stack
0.742, the three real blended-noise stacks 0.833 (main), 0.603 (min limit), 0.628 (max
limit); the base-terrain fill of 12 overworld chunks 0.938.

Server A/B (shared kit, 3 blocks, duplicate baseline, no Paper), CPU per chunk,
candidate / baseline, median [min-max], same direction in every block:

| Cell | Base ms/chunk | Cand / base | Noise band |
|---|---:|---:|---:|
| view r32, 1 worker | 19.07 | 1.008 [1.004-1.012] | 0.8 % |
| view r32, 4 workers | 28.74 | 1.011 [1.008-1.013] | 0.4 % |
| bulk r32, 1 worker | 17.36 | 1.008 [1.004-1.014] | 0.3 % |
| bulk r32, 4 workers | 23.52 | 1.011 [1.010-1.014] | 0.7 % |

Wall time follows CPU (1.008-1.014), peak RSS is flat, the view chunk sets are identical
across variants and every coordinate of the 65x65 bulk square is `minecraft:full` with no
extras.

Dropped: the candidate is 0.8-1.1 % slower, beyond the noise band in all four cells. The
kernel measurement says the vector loop itself is faster, so the next attempt should
explain the gap between the two (SMT sharing of the four server CPUs, code layout, or the
per-lane hash cost under the real octave mix) before adding more lanes. The work stays on
`wip/perf/simd`, not on this branch.

### Follow-up (2026-12-16): why the kernel won alone and lost in the server

Bulk cells only, three fresh VMs, one run per variant and block, process CPU per chunk,
median [min-max] against the base build. "Not taken" is the candidate binary with only its
two dispatch conditions patched, so the AVX2 kernel is present but never runs:

| Cell | Kernel not taken / base | Kernel taken / base | A/A band |
|---|---:|---:|---:|
| bulk r32, 1 worker | 1.029 [1.027-1.029] | 1.010 [1.009-1.010] | 0.53 % |
| bulk r32, 4 workers | 1.035 [1.032-1.041] | 1.007 [1.005-1.010] | 0.47 % |

The build that carries the kernel makes the scalar path about 3 % slower, and running the
kernel wins back only part of that. In that build the scalar corner loop is no longer
inlined into its volume wrappers; how much of the loss is inlining and how much is code
layout was not separated. The view cells were not tested this way. The volume wrappers the
kernel can reach are 3.8-6.8 % of server CPU, not the 23-28 % of the whole
`NoiseGenerator::fill`, and 95.3 % of the sampled points come from one shape, 5x49x5 at
steps 4/8/4. Noise SIMD is closed on this evidence. For any later kernel, the reference is
the scalar path of the base build, never the scalar compiled next to the kernel.

## 2026-12-15 - Tick A/B: shared compressed frames (dropped), player facts (kept)

Two candidates from the tick and network profile above, each measured against the same
baseline with the same protocol: three matched blocks on separate fresh 6-vCPU VMs, the
server on a 4-logical-CPU budget and the bench client on its own core, baseline, duplicate
baseline (the same binary rerun) and candidate in a per-block rotated order. Ratios are
paired inside a block and reported as median [min-max] over the three blocks; the noise band
of a metric is the largest `|duplicate / baseline - 1|`. Two workloads per candidate:
`mobs-2200` (canonical fixture, 120 s warm-up, 36 windows) and the 50-bot exploration (an
explore plan on that fixture's terrain, warm-up 0, 12 windows).

### Shared compressed frames (B9): dropped on memory

Candidate `891ca166` (reverted in `71eecd32`). The zlib body of a packet is a pure function
of its bytes and of the compression threshold, and the threshold is a server setting, so the
connection writer tasks kept the frames they had just compressed in a 32 MiB shared cache
(content hash, then a full byte comparison) and copied a frame instead of compressing the
same chunk packet again for every receiving player. Exactness: a cached frame is the
encoder's own output for identical packet bytes and the same threshold (unit test
`a_kept_frame_is_the_encoder_output` compares them for sizes from 0 to 64 KiB; a forced hash
collision only misses), so every connection writes the same bytes - only the per-connection
cipher runs per connection.

| Workload | Metric | Candidate / baseline | Duplicate / baseline (A/A) | Noise band |
|---|---|---:|---:|---:|
| explore | CPU ms/tick | 0.965 [0.953-0.976] | 1.000 [0.990-1.008] | 1.0 % |
| explore | MSPT mean | 1.007 [0.999-1.056] | 1.002 [0.994-1.018] | 1.8 % |
| explore | MSPT p95 | 1.013 [1.007-1.037] | 1.029 [1.004-1.034] | 3.4 % |
| explore | MSPT p99 | 1.033 [1.006-1.042] | 1.019 [1.009-1.035] | 3.5 % |
| explore | KiB/s per bot | 1.006 [1.000-1.007] | 0.999 [0.997-1.001] | 0.3 % |
| explore | Peak RSS | 1.069 [1.067-1.070] | 1.001 [0.999-1.005] | 0.5 % |
| mobs | CPU ms/tick | 0.981 [0.918-0.990] | 1.006 [1.005-1.015] | 1.5 % |
| mobs | MSPT mean | 0.990 [0.921-1.004] | 1.009 [1.009-1.017] | 1.7 % |
| mobs | MSPT p95 | 0.991 [0.912-1.013] | 1.019 [1.018-1.029] | 2.9 % |
| mobs | MSPT p99 | 0.979 [0.895-0.991] | 1.018 [0.983-1.033] | 3.3 % |
| mobs | Peak RSS | 1.082 [1.079-1.082] | 0.996 [0.995-1.003] | 0.5 % |

Dropped: CPU per tick falls 3.5 % in the exploration (beyond its 1.0 % band, same direction
in every block) and 1.9 % in mobs, but MSPT does not move beyond noise and peak RSS rises
6.9-8.2 % in every block, far beyond the 0.5 % band. Under the rule (nothing regresses
beyond noise in CPU, wall or RSS) a memory-for-CPU trade is not a win, as with mimalloc in
the build profile. The bots' aggregate KiB/s moves with chunk-send timing (the chunk counts
are equal); the bytes of each packet are unchanged by construction.

### Player facts without a world snapshot: kept (`c225708f`)

`player_facts` used to build a whole `LevelBlocks` snapshot - the obstacle box of every
loaded entity, the container viewers and the world - only to read the players' facts, and it
runs several times per accepted move packet (food exhaustion, fall damage, omen updates).
It now refreshes the rules and the difficulty exactly as `level_blocks` did and builds only
the player snapshot. Exactness: the facts come from the same `player_snapshot` over the same
players, tracking, level and teams, and the only side effects of the old path (the rule and
difficulty refresh) are kept; the dropped obstacle and viewer lists were stored in the
`LevelBlocks` that was thrown away. The `plank-app` suite passes, no golden changed.

| Workload | Metric | Candidate / baseline | Duplicate / baseline (A/A) | Noise band |
|---|---|---:|---:|---:|
| mobs | CPU ms/tick | 0.964 [0.962-0.967] | 1.007 [0.998-1.009] | 0.9 % |
| mobs | MSPT mean | 1.005 [1.001-1.007] | 1.004 [1.002-1.011] | 1.1 % |
| mobs | MSPT p95 | 1.005 [1.004-1.027] | 1.019 [0.990-1.030] | 3.0 % |
| mobs | MSPT p99 | 0.991 [0.989-1.029] | 0.995 [0.990-1.055] | 5.5 % |
| mobs | Peak RSS | 1.001 [1.000-1.004] | 1.000 [1.000-1.000] | 0.0 % |
| explore | CPU ms/tick | 0.991 [0.973-1.001] | 1.010 [0.989-1.022] | 2.2 % |
| explore | MSPT mean | 0.995 [0.951-1.006] | 1.022 [0.974-1.039] | 3.9 % |
| explore | MSPT p95 | 0.987 [0.981-0.994] | 0.998 [0.987-1.004] | 1.3 % |
| explore | MSPT p99 | 0.995 [0.994-1.059] | 1.001 [0.999-1.015] | 1.5 % |
| explore | Peak RSS | 1.004 [0.996-1.007] | 1.004 [1.001-1.008] | 0.8 % |

Kept: CPU per tick falls 3.6 % in `mobs-2200`, beyond the 0.9 % band and in the same
direction in every block, with MSPT and peak RSS unchanged beyond noise; in the exploration
every metric stays inside its band. The tick time does not follow the CPU drop in mobs: the
run holds 20 TPS and the tick is paced, so the saved work does not shorten the critical
path.

## 2026-12-15 - Section write path, second pass

Code under test: `perf/sections2` (from `integ/perf` at `1d9be33b`), the section/palette write
path again after the first pass. Where it went, from the folded stacks of the 2026-12-15
re-profile (kept outside the repository): of the 20-22 % block-write share, the surface
pass is the largest writer (6-8 % of all samples), then decoration (4-7 %), the terrain fill
(4 % in the four-worker and view cells) and ore (2-3 %). Inside the surface pass the hot
leaves were the per-state air/fluid lookups (`is_air` is the whole
`<[u8] as SliceIndex>::get` self time, 2.6 % of all), the section read behind it
(`Chunk::block` resolving its section per read, `u16::try_from` per state), the per-write
count update (i32 conversions), and in the terrain fill `BlockWriteBatch::record`'s
per-block range checks (3.8 % of all in the view) and `set_many`'s unpack/repack with a
palette search per block. Seed 1234567, structures on, fresh normal worlds.

Method: the shared A/B kit, Plank against Plank (no Paper cell), baseline and a duplicate
baseline (the same binary rerun) against the candidate, 3 matched blocks on separate fresh
VMs, the variant and cell order rotated per block. The four cells are start-up
pregeneration of radius 32 and a cold client join at view distance 32, each at 1 and 4
generation workers. The noise band of a metric and cell is the largest
`|duplicate/baseline - 1|` over the blocks; CPU is the server process's user plus system
time over the measured interval per chunk.

What changed (one commit per change, all kept):

| Commit | Change |
|---|---|
| `69def3c7` | The per-state tables of `plank-data` (block index, air, fluid) cover the whole u16 id space, so a lookup is one array read with no bounds check; unknown ids keep their old answers. |
| `2ae12c30` | The same for `plank-world`'s block flag table (`block_flags`). |
| `e60e7057` | The surface pass read `is_air` and `has_fluid` separately for every block it walked; it reads the block's flags once. `column_height` keeps the lowest section Y instead of asking per step. |
| `0f12daec` | Section count updates use `checked_add_signed` instead of widening to i32 and converting back through a `Result` (same answer, one branch). |
| `716af7b2` | `Chunk::block` resolves its section once: the block offset is computed in i64 (no overflow for any i32 pair, same answers as the old checked subtraction), then section and local Y are a shift and a mask. |
| `2fbdf44f` | A block write updates the four FINAL heightmaps from one flag lookup instead of one per kind. |
| `794ce0e5` | The terrain fill passes the in-chunk block offset to `BlockWriteBatch::record_at`, so the per-block range checks (`checked_sub`, `usize` conversion, `Option` filter) are gone; `record` keeps them for other callers. |
| `84e52a1c` | `set_many` decodes the storage in a tight loop, remembers the last palette answer (writes come in runs of one state) and repacks into the storage's own words instead of allocating a new buffer. |

Results, paired ratios within a block, median [min-max] over 3 blocks:

| Cell | Baseline CPU ms/chunk | Candidate CPU ms/chunk | cand/base CPU | Noise band CPU |
|---|---:|---:|---:|---:|
| view r32, 1 worker | 19.45 | 19.33 | 0.978 [0.968-0.994] | 1.3 % |
| view r32, 4 workers | 29.02 | 28.80 | 0.986 [0.975-0.993] | 1.1 % |
| bulk r32, 1 worker | 17.43 | 17.20 | 0.981 [0.969-0.987] | 0.7 % |
| bulk r32, 4 workers | 23.69 | 23.23 | 0.981 [0.971-0.982] | 0.8 % |

Every cell improves, in the same direction in every block, beyond its noise band:
1.4-2.2 % less CPU per chunk. Wall time follows (0.977, 0.985, 0.982, 0.983), peak RSS is
flat (0.997, 1.000, 0.999, 0.999 against bands of 0.2-0.6 %), the view chunk sets are
identical across variants and every bulk square is complete (4225/4225 `minecraft:full`
with no extras).

Kept and dropped:
- Kept: the eight changes above; one A/B measured the whole set and all four cells agree.
- Dropped: nothing was measured on its own this round, so there is no separately measured
  rejection to report. One idea was dropped before measuring: a manual range check in
  `Section::block` in place of `u16::try_from` (clippy's `checked_conversions` rightly
  calls the two the same code, so it was reverted rather than kept as churn).

Exactness: no golden was regenerated.
- `batched_set_blocks_equals_per_block` (property test) replays random write sequences
  against the per-block path over containers that grow through linear, hash-map and global
  palettes and compares the block container (palette order, bits per entry and packed
  words), the counts and the random-tick list order; `record_at_matches_record_inside_the_chunk`
  compares the two record paths across every section; `decode_into_matches_iter` compares
  the batched decode with the iterator for widths 0-32.
- The `plank-worldgen` suite (560 tests) passes, the worldgen goldens for seeds 0 and
  1234567 in all three dimensions included, as does the whole workspace suite
  (7,372 tests, 16 skipped) and `clippy --workspace --all-targets -D warnings`.

## 2026-12-16 - Section write path, third pass

Third pass over the section/palette path after the second-batch re-profile ("Chunk CPU
profile after the second batch", rank 1: 21.1 % of chunk CPU at one worker, 23.3 % at four).
Code under test: `perf/sections3` from `integ/perf` at `5a8cbbc5`, release build, seed
1234567, structures on, fresh normal worlds. The folded stacks are the re-profile's
(kept outside the repository, pregen r32 at 1 and 4 workers).

### Where it goes

The palette value read (`Option<&u32>::copied` under `PalettedContainer::value_of_raw`,
5.40 % self at one worker and 2.51 % at four) split by caller:

| Caller | w1 | w4 |
|---|---:|---:|
| surface pass, `SurfaceGenerator::apply_with` -> `Chunk::block` | 3.31 % | 1.78 % |
| decoration, `possible_biomes_around` -> `extend_chunk_biomes` | 0.77 % | - |
| heightmap priming, `block_at` | 0.47 % | 0.20 % |
| surface biome lookup, `stored_noise_biome` | 0.31 % | 0.10 % |
| feature placement, `FeatureLevel::noise_biome` | 0.21 % | - |
| ore placement, reads and writes | 0.18 % | 0.18 % |
| biome fill writes, `set_biome` | 0.09 % | 0.04 % |
| light engine, `state_at` | 0.07 % | 0.11 % |

The rows are rounded to 0.01 % and need not sum exactly to the total.

The surface pass is the only large reader: it resolved every block of a column through
`Chunk::block`, and `column_height` repeated that scan six times per column. The other
target, `PalettedContainer::grow_flat` (4.0 % self at one worker), was called from
`set_many` during the batched terrain fill: every fresh section starts single-valued, so
its first write of another state grows a zero-width palette by re-encoding all 4,096
entries through a one-entry mapping table.

### What changed

Measured one at a time, each on top of the previous tip:

| Commit | Change | Result |
|---|---|---|
| `e4b42d1c` | `set_many` writes a single-valued container straight into the grown storage, one write at a time, instead of growing step by step. | Dropped (within noise everywhere), reverted by `97656179`. |
| `84f97acc` | `Section::column_flags` returns the flags of a column's 16 blocks (a single-valued section is one lookup); the surface walk reads a section at a time, `column_height` reads a section column instead of a block at a time, and heightmap priming does the same per 16 offsets. | Kept. |
| `dfe9eac8` | `set_many` skips the first palette growth's re-encode: with a zero-width storage the flat buffer is all zeros, so the new palette is `[single, value]` and no entry changes. Later growths keep the general path. | Kept. |
| `dc933622` | The surface lookahead is served from the same per-column flags array as the main walk: the walk only descends, so each visited section is read once per column and the lookahead is an array read. | Kept. |

The first form traded the 4,096-entry grow loop for a located read-modify-write per written
block, which is a wash on a dense section; the reverted commit is the record of that. The
second form removes the grow loop without touching the write loop.

### Measurement

The shared A/B kit, Plank against Plank (no Paper cell), baseline and a duplicate baseline
(the same binary rerun) against the candidate, 3 matched blocks on separate fresh 6-vCPU
VMs, the server on a 4-logical-CPU budget, the variant and cell order rotated per block.
CPU per chunk is the server process's user plus system time over the measured interval per
chunk. Each row is one change measured alone; median [min-max] of the within-block
candidate/base ratio, and the noise band (largest `|duplicate/base - 1|`) in parentheses.

| Change | view r32 w1 | view r32 w4 | bulk r32 w1 | bulk r32 w4 |
|---|---:|---:|---:|---:|
| `e4b42d1c` (per-write form) | 1.001 [0.985-1.007] (1.8 %) | 0.997 [0.996-0.999] (0.3 %) | 0.999 [0.996-1.000] (0.2 %) | 1.001 [0.994-1.002] (0.3 %) |
| `84f97acc` (column reads) | 0.997 [0.992-1.011] (2.8 %) | **0.989 [0.988-0.996]** (0.4 %) | 0.990 [0.986-0.993] (1.0 %) | 0.994 [0.978-0.999] (1.3 %) |
| `dfe9eac8` (first growth) | 1.005 [0.999-1.006] (0.8 %) | 0.997 [0.995-1.007] (0.9 %) | **0.993 [0.990-0.993]** (0.4 %) | 0.999 [0.990-1.009] (0.9 %) |
| `dc933622` (lookahead) | 0.994 [0.986-0.999] (0.8 %) | **0.991 [0.988-0.992]** (0.4 %) | **0.993 [0.992-0.997]** (0.2 %) | **0.990 [0.988-0.995]** (0.8 %) |

Bold is strictly beyond that cell's noise band. Absolute CPU per chunk of each run:

| Change | view w1 | view w4 | bulk w1 | bulk w4 |
|---|---:|---:|---:|---:|
| `84f97acc` | 16.55 -> 16.57 | 25.36 -> 25.23 | 15.03 -> 14.92 | 20.75 -> 20.63 |
| `dfe9eac8` | 17.01 -> 16.99 | 25.50 -> 25.46 | 15.31 -> 15.21 | 20.79 -> 20.76 |
| `dc933622` | 16.40 -> 16.38 | 25.22 -> 24.95 | 14.91 -> 14.81 | 20.57 -> 20.40 |

Kept and dropped:
- Kept: `84f97acc`, `dfe9eac8`, `dc933622`. Each beats its band in at least one cell with the
  same direction in every block there (the column read wins view r32 at four workers, the
  first-growth skip wins bulk r32 at one worker, the lookahead wins three cells), and no
  cell regresses beyond its band in CPU, wall time or peak RSS.
- Dropped: `e4b42d1c` (the per-write form), within noise in every cell, so it was reverted
  whatever its profile share suggested.
- Fixed after review (`861f3ca3`): a column solid to the chunk's top block made the walk
  read one section past its cache (the walk starts at `height`, one above the chunk when the
  top block is solid); an offset outside the chunk now answers air without loading, and the
  starting section is clamped. A regression test compares the cached walk with a
  block-by-block oracle over the real surface pass on such a chunk (some columns full, some
  not, one with air and fluid pockets); `prime` and `column_height` are bounded and were
  checked for the same edge too.
- Not measured: caching `column_height` across the pass. A material rule can write
  `minecraft:air` over the top block of a column (the overworld surface rule has such a
  branch), so a cached height would need invalidation to stay exact; it was left out.
- The honest summary of the profile's 4.0 %: most of that sample share did not turn into
  server CPU. Skipping the first growth's re-encode won 0.7 % in one cell, and the
  per-write form won nothing.

### Exactness

No golden was regenerated.
- `column_flags_equal_block_flags` (new, randomized): over sections grown through every
  palette type, a column's flags equal `block_flags` of each block read one at a time.
- `batched_set_blocks_equals_per_block` (the old path as oracle): random write sequences
  through `Section::set_blocks` against `Section::set_block` per block, comparing the block
  container (palette order, bits per entry, packed words), counts and random-tick list
  order; it covers the fresh single-valued start and growth into 5+ bits.
- `skipping_air_sections_finds_the_same_height` compares `column_height` with a
  block-by-block scan over sections of stone, cave air, water and a range clipped by
  `min_y`.
- The `plank-worldgen` suite passes, the worldgen goldens for seeds 0 and 1234567 in all
  three dimensions included, as does the whole workspace suite (7,397 tests, 16 skipped);
  `clippy --workspace --all-targets -D warnings` is clean with and without
  `plank-testkit/docker`, and `fmt --all -- --check` is clean.

## 2026-12-15 - Surface rules, second pass

Code under test: `perf/surface2` (from `integ/perf`), the surface rule evaluator of
`plank-worldgen` and the biome zoom and ore placement it drives. The re-profile in "Chunk
CPU profile after the first batch" measured `integ/perf` at `6b70c5b0`; the first surface
pass (`cad752ef`) is an ancestor of that commit, so the re-profile already includes it (it
does not predate the surface-pass merge) and is the post-first-pass baseline: Surface rules
8.1-9.0 % of chunk CPU, `evaluate_condition` 7.3-8.2 % self, `block_biome` 2.7 %,
`do_place_ore` 3.8 %.

### Where the walk spends its time

A test-mode census over four overworld chunks counted condition evaluations per kind (the
test-mode tree/program cross-check evaluates each rule twice, so the counts are doubled; the
ranking is what matters): `vertical_gradient` (bedrock floor plus the deepslate band) first,
then `biome`, `above_preliminary_surface`, `stone_depth`, `block_biome` (one per solid
block), `water`; `noise_threshold` was rare in these chunks. The folded stacks put
`block_biome` at 10.6 % inclusive in pregen 1 worker, of which 3.7 points are the zoom's
per-block corner search and 3.5 the stored-biome reads it resolves; `evaluate_condition` is
9.0 % inclusive.

### Kept: four changes

| Commit | Change |
|---|---|
| `3f349540` | Ore placement precomputes each axis' normalized offset per vein (the x term is already per x), turns the y build-height check into clamped loop bounds and steps the visited-bitset index by the z stride. The visited set, the block order and every random draw are unchanged. |
| `b5c7f89c` | A material biome condition tests a precomputed set: a direct id compare for one biome, a bitset for several, instead of scanning the id list per block. |
| `dd374154` | The surface walk memoizes column-invariant condition values per column (stamped entries reused across columns): the stone-depth limit, the `y_above` threshold, the vertical-gradient anchors, the water offset, 2D noise samples and the preliminary surface level. 3D noise, water height, stone-depth counters and gradient draws stay per block; every branch keeps the same arithmetic in the same order. |
| `8835c2c4` | The biome zoom computes the four picks of a parent cell together, sharing each corner's x and z squared terms (only the y fraction changes within the cell). Every distance keeps `fiddled_distance`'s addition order, and the column tests compare every y against the block zoom. |

No measured candidate was dropped.

### Measurement

The shared server-level A/B kit, 3 blocks, duplicate baseline, no Paper, seed 1234567,
radius 32, 4-logical-CPU server budget. CPU per chunk in ms, median [min-max] of the
within-block candidate/base ratio:

| Cell | Base | Candidate | Candidate / base | Noise band |
|---|---:|---:|---:|---:|
| view r32, 1 worker | 19.11 | 17.61 | 0.922 [0.914-0.936] | 3.8 % |
| view r32, 4 workers | 28.75 | 26.86 | 0.933 [0.931-0.935] | 0.2 % |
| bulk r32, 1 worker | 17.28 | 15.90 | 0.920 [0.919-0.924] | 0.3 % |
| bulk r32, 4 workers | 23.48 | 21.97 | 0.937 [0.930-0.942] | 0.6 % |

Every cell is beyond its band with the same direction in every block: 6.3-8.0 % less CPU per
chunk. Wall follows CPU (0.907, 0.932, 0.918, 0.927). Peak RSS is flat in three cells (0.997,
1.000, 1.001); the view at 1 worker reads 1.010 [1.001-1.012] against a 0.7 % band, the one
metric outside its band, while the block-to-block spread of one binary there is about 25 MiB
(4 %), larger than the 4 MiB median difference, and the bulk cells that do the same surface
and ore work are flat. Chunk sets are identical across variants and every coordinate of the
65x65 bulk square is `minecraft:full` with no extras.

Exactness: no golden was regenerated.
- The tree evaluator remains the oracle at every block of the differential chunks (the
  test-mode assertion in `apply_with`), run by the whole workspace suite.
- The column zoom is compared to `zoomed_cell` at every y of many columns, with and without
  the shared row cache.
- The ore family goldens and the surface/post-carver goldens pass, and the workspace suite
  passes: 7,370 tests (16 skipped), the worldgen goldens for seeds 0 and 1234567 in all three
  dimensions included; `clippy --workspace --all-targets -D warnings` and
  `fmt --all -- --check` are clean.

### Rerun on fresh blocks

The same command was repeated on three fresh blocks (a new run name). CPU per chunk,
candidate/base median [min-max] with the band:

| Cell | Base | Candidate | Candidate / base | Noise band |
|---|---:|---:|---:|---:|
| view r32, 1 worker | 19.01 | 17.67 | 0.932 [0.921-0.934] | 1.0 % |
| view r32, 4 workers | 28.80 | 26.82 | 0.931 [0.927-0.937] | 0.7 % |
| bulk r32, 1 worker | 17.33 | 15.91 | 0.919 [0.918-0.920] | 0.4 % |
| bulk r32, 4 workers | 23.50 | 21.98 | 0.936 [0.934-0.941] | 0.6 % |

The win is reproduced (6.4-8.1 % less CPU, every cell beyond its band). The view-w1 CPU
band narrowed from 3.8 % to 1.0 % (the first run's duplicate was the outlier), and peak RSS
was flat in three cells (1.000, 0.999, 0.999) but again 1.008 [1.007-1.011] in view-w1 against
a 0.4 % band. A third fresh-block run compared the base, the first three commits (memo
included) and the tip: RSS was 601, 601 and 602 MiB (tip/base 1.003
[1.001-1.003]), so the +1 % did not reproduce and cannot be assigned to one change. It is
bounded: the memo is a stamped vector local to one surface pass and the zoom picks a stack
array, both dropped with the pass, the biome set is a one-time start-up allocation and the
ore axis a scratch buffer reused per feature; the same generation code in the 4-worker view
and both bulk cells is flat, and the largest observed absolute difference is about 6 MiB
(1 %) with no growth over time or chunks.

## 2026-12-15 - Aquifer, second pass

Code under test: `perf/aquifer2` (from `integ/perf`, merged with it at `f6613dda` before the
measurement), the `NoiseAquifer` and `ChunkNoise::compute_substance` of `plank-worldgen`. The
re-profile after the first batch put `ChunkNoise::compute_substance` at 5.9 % self CPU (7.6-8.0 %
inclusive) and the aquifer at 7-8 % of chunk CPU inclusive: the folded stacks put the per-block
2x3x2 search (the `AquiferCell` slice index, the squared distance, the ranking) and the distance
similarity inside it, while the per-cell fluid statuses are already cached by the first pass's
flat bounded grid.

Kept, one commit each:

| Commit | Change |
|---|---|
| `3b54519b` | `compute_substance` decides the solid block (`density > 0`) before it borrows the aquifer, like vanilla: most blocks of a chunk never touch the aquifer or its grid. |
| `5d51162c` | `AnchorCandidates` keeps the twelve cells of the 2x3x2 search around an anchor with their Y and their precomputed X/Z distance term, and rebuilds them only when the anchor (every 12 blocks in Y, 16 in X/Z) or the block column changes: the search then evaluates one Y term per cell. The two nearest are ranked first and the third and fourth lazily in a second pass (only when the similarity is positive), and the similarity's sign and flowing tests are integer comparisons, so the common path never divides. |
| `b3603117` | The exactness tests (below). |

Method: the shared server-level A/B kit (`--dup rerun --blocks 3 --no-paper`), Plank against
Plank, baseline `integ/perf` and a duplicate baseline (the same binary rerun) against the
candidate, 3 matched blocks on separate fresh 6-vCPU VMs, the server on a 4-logical-CPU budget,
seed 1234567, structures on, fresh normal worlds, the variant and cell order rotated per block.
CPU per chunk in ms, median [min-max] of the within-block candidate/base ratio:

| Cell | Base | Candidate | Candidate / base | Noise band |
|---|---:|---:|---:|---:|
| view r32, 1 worker | 17.80 | 17.36 | 0.979 [0.976-0.984] | 1.8 % |
| view r32, 4 workers | 26.66 | 25.93 | 0.973 [0.971-0.976] | 0.3 % |
| bulk r32, 1 worker | 15.71 | 15.38 | 0.976 [0.972-0.980] | 0.7 % |
| bulk r32, 4 workers | 21.60 | 21.21 | 0.977 [0.971-0.984] | 1.2 % |

Every cell wins in the same direction in every block and beyond its noise band: 2.1-2.7 % less
CPU per chunk. Wall time follows (0.969, 0.978, 0.974, 0.974) and peak RSS is flat (1.000,
0.997, 1.000, 0.997 against bands of 0.8, 0.3, 0.1 and 1.9 %). The duplicate baseline's own CPU
ratios are 1.012 [1.002-1.018], 1.000, 1.003 and 0.996, which are the bands above. Chunk sets
are identical across variants and every coordinate of the 65x65 bulk square is
`minecraft:full` with no extras in every block.

An earlier A/B of the same branch against the then-current `integ/perf` tip showed the
candidate 4-6 % slower in every cell; that tip had moved past the branch point and carried the
surface, biome and ore second passes, which the branch lacked. The branch was merged with
`integ/perf` and the table above is the re-measurement.

Exactness (no golden regenerated):
- The first pass's substance-sequence differential hashes are unchanged (18 aquifer cases of
  `overworld`, `amplified` and `large_biomes` over 3 seeds and 2 chunks, 26,496 sampled calls
  each, plus the four no-aquifer settings), and a new test walks three whole chunks in fill
  order (z, x, y from the top down, the real final density) and compares the hashed substance
  sequence with the descriptor cache cleared before every block, so the reuse provably does not
  change a result or the lazy status order.
- A new test compares the two-slot ranking with the lazy third and fourth against the
  four-slot walk over 4,000 random candidate sets with many ties, and another pins the integer
  sign and flowing comparisons against the f64 similarity for every gap.
- The worldgen goldens for seeds 0 and 1234567 in all three dimensions pass, and so does the
  whole workspace suite.

## 2026-12-15 - Compression

Code under test: `perf/compress` from `integ/perf` (`f6613dda`), release build, every setting
at its default. The 2026-12-15 tick and network profile put zlib at 17.1 % of the 50-bot
exploration window, all of it in the connection writer tasks compressing chunk packets, and
2-4 % of chunk generation is serialisation on the save side.

### What changed

Compression now goes through libdeflate (through `libdeflater`, Apache-2.0 bindings to
MIT-licensed libdeflate; both GPLv3-compatible; the C builds on Linux and Windows MSVC, x86-64
and ARM) at level 6, the level Plank and Java's `Deflater` used:

- `plank-protocol`: frame bodies are compressed with a reusable `FrameCompressor`
  (`FrameEncoder::encode_with`) instead of a fresh `ZlibEncoder` per packet. `plank-net`
  keeps one per runtime thread (`thread_local!`), because libdeflate's state is about a
  megabyte and one per connection would cost tens of megabytes, while one shared behind a
  lock would serialise every writer and block tokio workers during deflate calls.
- `plank-anvil`: region zlib records use a `RegionCompressor` kept per chunk worker. gzip
  records keep flate2 so their header stays byte-identical to Java's `GZIPOutputStream`.

### Micro-benchmarks

Release build, one sandbox VM, same input for every codec:

| Input | zlib-rs, fresh per packet | zlib-rs, reused state | libdeflate 6 | libdeflate 9 |
|---|---:|---:|---:|---:|
| 8 synthetic chunk-packet-like bodies (4.57 MB), 120 rounds, time | 4.844 s | 4.576 s | 2.987 s | 3.314 s |
| compressed bytes | 259,140,480 | 259,140,480 | 257,933,760 | 256,810,680 |
| 18 real Paper region payloads (378,233 B raw), 200 rounds, time | 0.566 s | 0.548 s | 0.408 s | 1.014 s |
| compressed bytes | 10,356,600 | 10,356,600 | 10,182,800 | 10,082,600 |

libdeflate 6 is 1.62x faster than zlib-rs on chunk-packet-like data and 1.39x on real region
payloads, and its output is 0.5-1.7 % smaller, so the bytes sent do not grow. Level 9 buys
another 0.4 % of size for less speed than level 6 and is not used.

### Tick A/B

The tick kit's protocol: three matched blocks on separate fresh 6-vCPU VMs, the server on a
4-logical-CPU budget and the bench client on its own core, baseline, duplicate baseline and
candidate in a per-block rotated order. `mobs-2200` (canonical fixture, 120 s warm-up, 36
windows) and the 50-bot exploration (explore plan on that fixture's terrain, warm-up 0, 12
windows). Ratios are paired inside a block, median [min-max] over the blocks; the band is the
largest `|duplicate / baseline - 1|`.

| Workload | Metric | Candidate / baseline | Duplicate / baseline (A/A) | Noise band |
|---|---|---:|---:|---:|
| explore | CPU ms/tick | 0.970 [0.957-0.979] | 0.996 [0.979-0.999] | 2.1 % |
| explore | MSPT mean | 0.988 [0.972-0.991] | 0.998 [0.969-1.000] | 3.1 % |
| explore | MSPT p95 | 0.997 [0.975-1.017] | 1.009 [0.977-1.018] | 2.3 % |
| explore | MSPT p99 | 0.980 [0.905-0.999] | 0.969 [0.969-0.981] | 3.1 % |
| explore | KiB/s per bot | 0.997 [0.997-1.003] | 0.998 [0.994-1.000] | 0.6 % |
| explore | Peak RSS | 1.003 [0.996-1.003] | 0.998 [0.998-1.001] | 0.2 % |
| mobs | CPU ms/tick | 0.974 [0.974-0.979] | 0.999 [0.996-1.004] | 0.4 % |
| mobs | MSPT mean | 0.998 [0.992-0.999] | 1.004 [0.994-1.005] | 0.6 % |
| mobs | MSPT p95 | 0.996 [0.984-1.027] | 0.995 [0.990-1.019] | 1.9 % |
| mobs | MSPT p99 | 0.996 [0.953-1.052] | 0.987 [0.985-1.044] | 4.4 % |
| mobs | KiB/s per bot | 1.005 [0.999-1.007] | 0.990 [0.989-1.008] | 1.1 % |
| mobs | Peak RSS | 1.003 [1.002-1.003] | 1.000 [0.998-1.005] | 0.5 % |

CPU per tick falls 2.6 % in `mobs-2200` (band 0.4 %) and 3.0 % in the exploration (band
2.1 %), the same direction in every block of both workloads. The earlier runs of the same
A/B agree: with one shared compressor behind a lock, 0.966 [0.946-0.978] mobs against a
1.7 % band and 0.982 [0.978-0.993] explore against 2.5 %, and before the branch was rebased
0.960 mobs and 0.977 explore. MSPT stays within noise (the server holds 20 TPS and the tick
is paced), and the bots' KiB/s moves by at most 0.5 %, so the workload is unchanged. Peak
RSS is +1.7 MiB (0.3 %) in both workloads - the four runtime threads' compressor states -
within the mobs 0.5 % band and just over the exploration's very tight 0.2 % band.

### Chunk kit: region writes

`kit/ab.sh --repo <perf/compress worktree> --base integ/perf --cand perf/compress --dup
rerun --blocks 3 --no-paper`, the four cells of the chunk-generation contract, baseline,
duplicate baseline and candidate per block:

| Cell | Base CPU ms/chunk | Candidate / base | Duplicate / base (A/A) | Noise band | Peak RSS |
|---|---:|---:|---:|---:|---:|
| view r32, 1 worker | 17.59 | 0.996 [0.995-0.996] | 1.001 [0.994-1.009] | 0.9 % | 1.001 |
| view r32, 4 workers | 26.67 | 0.999 [0.999-1.004] | 1.003 [1.003-1.005] | 0.5 % | 1.000 |
| bulk r32, 1 worker | 15.87 | 0.994 [0.962-0.995] | 0.998 [0.974-1.003] | 2.6 % | 1.003 |
| bulk r32, 4 workers | 21.75 | 0.991 [0.989-1.003] | 0.995 [0.990-1.000] | 1.0 % | 1.000 |

Every cell is within noise (0.4-1 % lower CPU, never beyond its band), peak RSS is flat
within its band except a 0.3 % bulk-w1 blip (about 1 MiB, one chunk worker's compressor), and
the 65x65 bulk square is complete in every variant (4225/4225 FULL, no extras). Two earlier
runs of the same command are not reported: `integ/perf` gained the merged `perf/sections2`
and `perf/surface2` work between this branch's base and those snapshots, so their baseline
was not this branch's baseline and they showed a spurious 1.5-10 % "regression".

### Exactness

- Frames: the encoder's output is a standard zlib stream and every roundtrip test decodes it
  back (sizes 0 to 300,000 bytes, including partial reads); a reused compressor writes
  byte-identical frames to a fresh one (`a_reused_compressor_writes_the_same_frames`), the
  threshold rule is unchanged (below-threshold packets are sent raw with data length 0), and
  the compressed size is smaller, not larger. Packet order is unchanged: one frame per queued
  packet, in queue order.
- Region records: the 13 committed Paper chunk fixtures (gzip, zlib, none) decode to equal
  NBT, and the region suite reads back every written record byte for byte.
- Paper readability: in the Docker differential, `differential_save::plank_world_opens_in_paper`
  (a world Plank created, pregenerated and saved opens in Paper unchanged) and
  `a_played_world_round_trips_between_paper_and_plank` pass. `vanilla_layout_import_opens_in_paper`
  fails on the root saved-data snapshot (Plank writes a `world_border.dat` after the import),
  which is a level saved-data behaviour, not compression: the gzip bytes of every file both
  sides compare are identical.

### Decision

Kept (`cad1a472`, `b7a9707b`): CPU per tick is 2.6 % lower in `mobs-2200` and 3.0 % lower in
the 50-bot exploration, both beyond their noise bands in every block, and the
chunk-generation A/B is neutral in all four cells with flat RSS. Peak RSS costs 1.7 MiB
(0.3 %) for the runtime threads' compressor states: inside the mobs band, just over the
exploration's 0.2 % band, and bounded, unlike the dropped 32 MiB frame cache (+6.9 %). A
bounded shared frame cache was not measured again on top of this change: the 2026-12-15 tick
A/B already dropped the 32 MiB version on RSS, and with compression 1.6x cheaper its
remaining CPU win shrinks further.

## 2026-12-15 - Biome fill, second pass

Code under test: `perf/biome2` (from `integ/perf` at `f6613dda`, which already carries the
bounded climate search of the first pass and the shared zoom picks of the surface second
pass), the climate sampling of `plank-worldgen`'s biome source and the parameter search.
The "Chunk CPU profile after the first batch" section's folded stacks put the biome stage at
12.6 / 15.5 / 13.4 % of chunk CPU (pregen 1 worker, pregen 4 workers, cold view), and the
stage is now the second largest after noise. Measured with the shared A/B kit (`--dup rerun
--blocks 3 --no-paper`, 3 matched blocks on fresh 6-vCPU cloud VMs, 4-logical-CPU server
budget, seed 1234567, structures on, fresh world).

### Where the 12-15 % goes

The folded stacks split by what a sample is inside (a sample counts once per group; a
sample inside a climate sample counts there even when its innermost symbol is a noise or
lerp frame, which is why these shares are a superset of the stage partition):

| Group | pregen w1 | pregen w4 | view w1 |
|---|---:|---:|---:|
| Climate sampling in the biome fills | 2.57 % | 3.34 % | 2.93 % |
| Tree search in the biome fills | 3.62 % | 4.91 % | 4.05 % |
| Zoom and biome lookups in the surface pass | 7.15 % | 9.12 % | 7.65 % |
| Total | 13.3 % | 17.4 % | 14.6 % |

Inside the fills, 3.2-4.6 points are the surface pass resolving cells of other chunks
(`stored_noise_biome`): it reproduces a neighbouring chunk's fill on demand, and each
neighbour is filled once for itself and again by the first surface pass that reads it. The
zoom group is the largest: `pick_cell_rows` alone is 3.7-4.8 % self.

### Kept: three changes

| Commit | Change |
|---|---|
| `e8f2d692` | Y-independent climate samples are cached per column. Five of the six climate outputs (everything but the Y gradient of depth) ignore Y - a noise scaled to zero in Y and the shifts it reads - yet were recomputed at every quart Y (96 times per column). With a column context, `Noise`/`ShiftedXz` now cache by (sampler, x, z), and a `Cache` cell whose input is Y-independent keys at `y = 0`, so the shared shift/offset caches stay warm down a column too. |
| `b1ef4ae1` | The search returns the previous result without walking the tree when its distance is zero: a squared distance is never negative and a leaf must be strictly closer to replace the candidate, so an exact candidate cannot be beaten. The per-list previous result also moves from a `HashMap` to a dense `Vec` indexed by the list id, dropping a SipHash per lookup. |
| `542ca0cf` | The distance sums its seven axes in stored order and stops once the partial sum cannot beat the limit, so the axes are stored narrowest-interval first: after the R-tree is built (shape and child order untouched), every stored parameter space and the leaf table are permuted, and a search permutes its target the same way. The sum is exact integer arithmetic, so reordering changes no distance. |

### Measurement

CPU per chunk, candidate/base median [min-max] of the within-block ratios, for the final
branch (all three commits):

| Cell | Base ms/chunk | Candidate ms/chunk | Candidate / base | Noise band |
|---|---:|---:|---:|---:|
| view r32, 1 worker | 17.44 | 17.18 | 0.982 [0.981-1.005] | 2.2 % |
| view r32, 4 workers | 26.55 | 26.21 | 0.987 [0.981-0.992] | 0.4 % |
| bulk r32, 1 worker | 15.72 | 15.46 | 0.984 [0.981-0.998] | 0.7 % |
| bulk r32, 4 workers | 21.69 | 21.46 | 0.994 [0.984-0.999] | 0.6 % |

View 4 workers and bulk 1 worker beat their band with the same direction in every block
(1.3 and 1.6 % less CPU per chunk); the other two cells read 0.982 and 0.994 but stay within
their band (the view-1-worker band is one duplicate-baseline outlier at 2.2 %). Wall time
follows CPU (0.981-0.985). Peak RSS is flat to within 1 MiB (ratios 0.998-1.005); the one
ratio outside a band is view 4 workers at 1.002 against a 0.1 % band - 1 MiB on 607 MiB,
well inside the 606-628 MiB block-to-block spread of the same binary. Chunk sets are
identical across variants in every block and all 4,225 bulk coordinates are
`minecraft:full` with no extras.

The first two commits were measured alone before the axis order was added (same kit, fresh
blocks): view w1 0.989 [0.985-0.991] (band 1.4 %), view w4 0.994 [0.989-0.995] (0.2 %),
bulk w1 0.995 [0.993-0.999] (0.5 %), bulk w4 0.991 [0.990-0.994] (0.5 %). The third commit is
part of the final run above; its own incremental effect is not separated from the noise of a
cross-run comparison.

### Exactness (no golden regenerated)

- The column climate sampler is compared with the per-point sampler, value for value, at
  every quart position of five chunk columns (including negative and far ones) for all
  built-in settings (overworld, large biomes, amplified, nether, end, caves, floating
  islands) and two seeds - the test that the caching and the flat-Y cache keys never change
  a climate value.
- The whole `plank-worldgen` suite passes, including the biome cell hash of eight chunks
  against vanilla 26.3, the brute-force search comparison on tied synthetic lists, both
  multi-noise presets and real router climate for overworld, large biomes, amplified and
  nether (every target from a previous-result hint and an arbitrary hint, so tie handling is
  exercised), and the worldgen goldens for seeds 0 and 1234567 in all three dimensions.
- The workspace suite passes: 7,375 tests run, 7,375 passed, 16 skipped; `fmt --all --check`,
  `clippy --workspace --all-targets -D warnings` and the same clippy with
  `plank-testkit/docker` are clean.

### Dropped: one flat copy of the chunk's biome cells (commit `4c433455`, reverted in `033bee9e`)

The palette read behind a biome lookup repeats for every block that picks the same cell
(about 64 times per cell), so the surface pass copied the chunk's biome container once into
a flat array and served this chunk's cells from it. It measured slower, not faster: CPU per
chunk candidate/base was 1.002 [0.997-1.005] (view w1), 1.010 [1.008-1.016] (view w4,
beyond its 0.7 % band), 1.005 [1.000-1.006] (bulk w1) and 1.004 [0.999-1.015] (bulk w4).
The column cache in front of the lookups already absorbs most repeats, so the 1,536-read
copy and the per-call cell arithmetic cost more than the palette reads they replaced. The
commit is reverted; no flat-cell read is kept.

### Considered, not kept

- Sharing climate samples between neighbouring chunks: a chunk's quart columns are
  `4·chunk .. 4·chunk+3`, disjoint from its neighbours, so a cache keyed by quart position
  can never hit across chunks. What neighbours do share is the perlin lattice, the variant
  the density pass already measured slower, so it was not repeated.
- Caching a chunk's own fill for the surface resolver: it would remove the 3.2-4.6 points of
  duplicated fills, but the resolver's recomputation deliberately follows the fill order
  because the search keeps the previous result on ties; a cached value from a different fill
  could disagree at a parameter-boundary tie, so it is rejected on exactness.
- The zoom picks are recomputed per column and parent cell, but every column of a chunk has
  a distinct (parent cell, fraction) key, so there is nothing to share across columns; the
  row hashing is already memoized. A corner prune (skip the Y term when the X/Z terms alone
  exceed the best) is estimated below the noise band and was not tried.

## 2026-12-15 - Features and structures, second pass

Second pass over decoration and structure starts/references after the re-profile above
(rank 4: features 7.6-13.0 % of chunk CPU, structure starts/references 3.8-4.6 %). Code
under test: `perf/features2` on `integ/perf` `31ecf130`, which already holds the first
features pass (the section above), release build, seed 1234567, structures on. The folded
stacks still put ore placement first in decoration (`do_place_ore` 3.8 % and `place_ore`
1.9 % self at one worker, 14 % inclusive) with the per-block section lookups, the rule
matching, the sphere bounds and the heightmap probe behind it, then the tree shape pass and
the start/reference walk. The changes tried below remove per-block lookups and repeated
queries; none touches a random draw or a write.

Nothing is kept. Measured alone, then dropped:

| Commit | Change |
|---|---|
| `4f98d6cf` | `BitStorage::locate` finds a value's word with a magic multiply (Granlund-Montgomery: `n / d == (n * magic) >> 38` for every `n` below `2^32`) instead of two hardware divisions. Block palettes of 5-7 bits, biome containers and heightmaps all have a non-power-of-two values-per-word count and took the dividing path; widths where `64 / bits` is a power of two keep their shift path. A unit test checks the multiply against the divider for every width 1-32 and indices up to `2^20`. |

Measurement with the shared A/B kit (`--dup rerun --blocks 3 --no-paper`, 3 matched blocks,
one fresh 6-vCPU cloud VM per block, 4-logical-CPU server budget, fresh world): `cand / base`
CPU per chunk, median [min-max] over the blocks.

| Cell | Base ms/chunk | Candidate ms/chunk | Candidate / base | Noise band |
|---|---:|---:|---:|---:|
| view r32, 1 worker | 16.62 | 16.60 | 0.999 [0.996-1.004] | 0.5 % |
| view r32, 4 workers | 25.53 | 25.41 | 0.997 [0.994-0.997] | 0.3 % |
| bulk r32, 1 worker | 15.02 | 15.06 | 1.002 [1.000-1.004] | 0.4 % |
| bulk r32, 4 workers | 20.82 | 20.90 | 1.004 [1.001-1.011] | 1.0 % |

No cell is beyond its band: the view at four workers reads 0.3 % less CPU against a 0.3 %
band, and the bulk cells read 1.002 and 1.004, so there is no win to keep and the commit is
reverted. The division was not as large a part of a block access as its sample share
suggested. Peak RSS
ratios are 0.996-1.002 against bands of 0.3-0.7 %. Exactness: the whole workspace suite
passes (7,382 tests, 16 skipped) and no golden was regenerated.

Also dropped: one branch of seven changes, measured as a whole against `integ/perf`:

| Commit | Change |
|---|---|
| `fadf6304` | Ore rule tests get the block index resolved once per block instead of once per target. |
| `e5508c3d` | `StartCache::references` scans the 17x17 start cells under one map lock instead of one lock and two reference-count changes per chunk. |
| `4484a6d4` | `possible_biomes_around` collects into one vector and sorts it instead of inserting into a `BTreeSet`. |
| `69d20e74` | The ore scan's axis slots are counted with plain loops instead of range iterators. |
| `16851e47` | `PlacedFeature::place_checked` places the last modifier's positions directly instead of pushing and popping them. |
| `b03a431f` | `Decorator` sorts the step's feature indices instead of inserting them into a `BTreeSet`. |
| `cc11e7a5` | The ore scan caches resolved sections (vanilla's `BulkSectionAccess`), re-reading a section after a write. |

| Cell | Candidate / base | Noise band |
|---|---:|---:|
| view r32, 1 worker | 1.003 [0.996-1.010] | 1.6 % |
| view r32, 4 workers | 1.003 [1.002-1.008] | 0.2 % |
| bulk r32, 1 worker | 1.002 [0.992-1.007] | 1.6 % |
| bulk r32, 4 workers | 1.007 [1.005-1.010] | 0.6 % |

No cell wins; the two four-worker cells are beyond their band in the wrong direction, so
the branch is dropped.

Two earlier forms of cached block access were dropped on their own evidence before that
branch. A general section cache in `FeatureLevel` hit only 58 % of reads with eight entries
and 60 % with 64: most reads are one-use streaming scans (a column scan walks a whole
height at a time) that evict the hot sections and pay the insert on top. Scoping the cache
to ore placement and re-reading a section after each write raised the hit rate to 99.3 %
(the ore scan writes a block at most tested positions, so each write had dropped the
section), but its branch measured no faster either: the plain chunk lookup is cheaper than
a cached read plus the per-write invalidate/refresh.

## 2026-12-16 - Tick A/B: entity obstacle boxes on demand

Code under test: `perf/boxes` from `integ/perf` at `e6990fd8`, release build, every setting
at its default. Kept commits `aca49fa8` and `4f1c6f82`. Machine: a 6-vCPU Linux cloud VM,
the server pinned to a 4-logical-CPU budget and the bench client to the remaining core.

Where it went: the 2026-12-15 tick and network profile ranked level inputs second for
`mobs-2200` (15.6 % of the window, `building_entity_boxes` 14.2 % inclusive): every
`level_blocks()` view filtered and boxed all loaded entities, and the move packet path
builds three views per accepted move (food exhaustion, fluid state, fall damage) that never
ask an obstacle question. The player-facts half was fixed earlier (`c225708f`); this is the
rest.

### What changed

| Commit | Change |
|---|---|
| `aca49fa8` | `building_entity_boxes` walks the store's record map directly (`EntityStore::values`) instead of the id `BTreeSet` plus one hash lookup per id. The box order is no longer the id order; only `obstructing` reads the list and it is an `any` over the boxes, so the order is not observable. |
| `4f1c6f82` | `LevelBlocks` keeps only the players' boxes and builds the store's entity boxes on the first `obstructing` call (`with_building_entities`). `context()` pins that snapshot before handing out a mutable world, so the boxes are exactly the construction-time snapshot the eager list was, even if a rule adds, removes or moves an entity through the same view. |

### Exactness

- The old eager list stays as the test oracle (`eager_obstacles`): a randomized test
  (`lazy_building_entity_boxes_match_the_eager_snapshot`) compares `obstructing` over 40
  rounds of random adds of building (primed TNT) and non-building (experience orb) records,
  removals, short moves and teleports, with 200 random boxes per round. It also mutates the
  store through the view's own `context()` and checks the answers stay the construction
  snapshot (the pin).
- `values_are_the_same_records_as_iter` checks the unordered walk yields the same record set
  as the id-ordered one.
- The whole workspace suite passes and no golden was regenerated.

### Tick A/B

The tick kit's protocol: three matched blocks on separate fresh 6-vCPU VMs, the server on a
4-logical-CPU budget and the bench client on its own core, baseline, duplicate baseline
(the same binary rerun) and candidate in a per-block rotated order. `mobs-2200` (canonical
fixture, 120 s warm-up, 36 windows) and the 50-bot exploration (explore plan on that
fixture's terrain, warm-up 0, 12 windows). Ratios are paired inside a block, median
[min-max] over the blocks; the noise band is the largest `|duplicate / baseline - 1|`.

| Workload | Metric | Candidate / baseline | Duplicate / baseline (A/A) | Noise band |
|---|---|---:|---:|---:|
| mobs | CPU ms/tick | 0.886 [0.884-0.890] | 1.001 [0.985-1.002] | 1.5 % |
| mobs | MSPT mean | 0.919 [0.915-0.922] | 1.001 [0.980-1.003] | 2.0 % |
| mobs | MSPT p95 | 0.919 [0.912-0.938] | 1.009 [0.986-1.011] | 1.4 % |
| mobs | MSPT p99 | 0.928 [0.925-0.945] | 1.029 [1.015-1.038] | 3.8 % |
| mobs | KiB/s per bot | 0.992 [0.989-1.005] | 1.005 [0.996-1.007] | 0.7 % |
| mobs | Peak RSS | 0.999 [0.995-1.005] | 1.000 [0.997-1.005] | 0.5 % |
| explore | CPU ms/tick | 0.990 [0.981-0.998] | 1.008 [0.995-1.008] | 0.8 % |
| explore | MSPT mean | 0.981 [0.971-0.982] | 0.994 [0.992-1.006] | 0.8 % |
| explore | MSPT p95 | 0.986 [0.969-0.989] | 1.001 [0.998-1.002] | 0.2 % |
| explore | MSPT p99 | 1.013 [0.993-1.016] | 0.984 [0.978-1.003] | 2.2 % |
| explore | KiB/s per bot | 1.001 [0.998-1.003] | 1.001 [0.999-1.003] | 0.3 % |
| explore | Peak RSS | 0.998 [0.997-1.001] | 1.000 [1.000-1.001] | 0.1 % |

### Decision

Kept both. In `mobs-2200` CPU per tick falls 11.4 % (band 1.5 %) in every block, and MSPT
mean and p95 fall 8.1 % (bands 2.0 and 1.4 %), with peak RSS, KiB/s and the chunk count flat.
In the 50-bot exploration CPU per tick reads 0.990 [0.981-0.998] against a 0.8 % band: the
same direction in every block and just past the band, MSPT mean and p95 are 1.9 % and 1.4 %
lower against 0.8 % and 0.2 % bands, and p99 (1.013) stays inside its 2.2 % band. Nothing
regressed beyond noise.

The store's per-candidate slot lookup was the other half of the profile's entity store row:
the id-ordered record walk that `aca49fa8` removes is most of it, but the spatial queries
still hash a record per candidate that passes their chunk filter. Filing the box or the slot
in the index entry would remove that too, but the filed box would have to be invalidated on
every move and pose change, and it was left out.

## 2026-12-15 - Chunk CPU profile after the second batch

Re-run of the chunk CPU sampling profile on the integrated tree after the second batch of
phase-2 work. Code under test: `integ/perf` at `31ecf130`, seed 1234567, structures on, fresh
normal worlds. Same machine class (a 6-vCPU Linux VM, AMD EPYC 9J14, 3 cores with 2 SMT
threads each), same cells and the same tooling as the two profiles above: the benchmark-only
in-process sampler (pprof-rs, 199 Hz of process CPU time, frame pointers, `SIGUSR1`/`SIGUSR2`
windows), radius-32 pregeneration with 1 and 4 workers and a cold view join at radius 32.
Since the last profile (`6b70c5b0`) the tree gained the features batch, the surface second
pass, the section-write second pass, the aquifer second pass, the biome-search second pass
and libdeflate compression. Raw folded stacks, logs and the per-cell analysis are kept
outside the repository.

The cold view cell is missing this round: the job carrying it did not finish inside the
measurement VM's time limit, so no view profile was written. The two pregen cells below are
complete; the view columns keep the first profile and the previous one.

### Cell cost

| Cell | Chunks | Wall s (first / prev / now) | Server CPU s (first / prev / now) | CPU per chunk ms (first / prev / now) | Ratio prev -> now | Samples (first / prev / now) |
|---|---|---|---|---|---|---|
| pregen r32, 1 worker | 4,225 | 95.1 / 78.9 / 63.3 | 98.3 / 81.8 / 64.4 | 23.3 / 19.4 / 15.2 | 0.78 | 19,272 / 16,120 / 12,806 |
| pregen r32, 4 workers | 4,225 | 30.7 / 24.1 / 22.7 | 109.8 / 89.2 / 68.7 | 26.0 / 21.1 / 16.3 | 0.77 | 21,304 / 17,519 / 13,675 |
| cold view r32, 1 worker | 3,725 | 87.6 / 71.7 / - | 101.1 / 83.8 / - | 27.1 / 22.5 / - | - | 19,527 / 16,230 / - |

Do not read the last ratio as a measured gain. The kernel's CPU counter was not recorded this
time, so the new CPU is the number of samples divided by 199 Hz, while the two older columns
come from `/proc`. The matched A/Bs are the numbers to trust, and they say less: the product
of the second batch's own medians (features, surface, sections, aquifer, biome) is 0.82 for
one worker and 0.85 for four, against 0.78 and 0.77 here. The four-worker cell is the
weaker one: its wall time fell only 6 %, and the biome A/B measured 21.5 ms per chunk on
nearly the same code under its 4-CPU budget, against 16.3 ms here. How much of that is the
sampler missing samples and how much the different CPU budget was not separated. Use this
profile for where the time goes, not for how much was saved.

Thread split: pregen 1 worker 95.9 % in the single pregen thread and 4.0 % chunk IO; pregen 4
workers 28.6 / 16.3 / 17.0 / 35.6 % over the four pregen threads and 2.4 % chunk IO (more
uneven than the previous 33.7 / 30.2 / 18.0 / 15.3 %, the same scheduling tail).

### Stage shares

The same partition as the two profiles before (each sample counts once, for the innermost
matching stage), first profile / previous / now:

| Stage | w1 first | w1 prev | w1 now | w4 first | w4 prev | w4 now | view first | view prev | view now |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Column fill, block writes (sections, palette, bit storage) | 24.4 | 20.2 | 21.1 | 27.0 | 21.5 | 23.3 | 27.3 | 21.8 | - |
| Biome fill (multi-noise search, climate distance, biome zoom) | 11.9 | 12.6 | 10.1 | 14.6 | 15.5 | 14.5 | 11.1 | 13.4 | - |
| Aquifer | 10.7 | 0.6 | 0.7 | 12.7 | 4.1 | 0.7 | 11.2 | 6.8 | - |
| Features/decoration | 10.8 | 13.0 | 12.6 | 8.6 | 10.1 | 9.9 | 6.5 | 7.6 | - |
| Surface rules | 8.8 | 8.1 | 9.1 | 8.8 | 8.9 | 5.0 | 7.9 | 9.0 | - |
| Noise volumes | 9.1 | 19.1 | 13.0 | 6.8 | 7.1 | 15.4 | 9.6 | 10.4 | - |
| Rest of the density graph (sampler, squeeze, cache) | 7.4 | 7.5 | 13.1 | 5.8 | 8.6 | 8.4 | 7.7 | 7.9 | - |
| Allocation/free | 3.6 | 5.5 | 3.9 | 2.2 | 4.6 | 3.1 | 2.9 | 3.5 | - |
| Structure starts/references | 2.9 | 3.8 | 4.3 | 3.4 | 4.2 | 5.8 | 3.9 | 4.6 | - |
| Other worldgen | 2.3 | 1.3 | 1.1 | 3.7 | 5.5 | 4.1 | 2.2 | 1.3 | - |
| Light engine | 2.0 | 2.2 | 3.0 | 2.0 | 3.4 | 3.0 | 0.5 | 0.8 | - |
| Serialization/compression/region IO | 1.8 | 2.0 | 2.1 | 1.3 | 1.8 | 1.1 | 2.7 | 4.0 | - |
| Interpolation | 1.8 | 1.6 | 2.8 | 1.2 | 1.7 | 2.7 | 1.8 | 2.8 | - |
| Carvers | 1.0 | 1.8 | 2.3 | 1.0 | 1.9 | 2.0 | 1.7 | 1.2 | - |
| Storage/other | 0.9 | 0.2 | 0.4 | 0.3 | 0.2 | 0.3 | 1.1 | 2.0 | - |
| Locks/waits/idle | 0.4 | 0.1 | 0.2 | 0.3 | 0.4 | 0.2 | 0.3 | 0.4 | - |
| Heightmaps | 0.4 | 0.3 | 0.3 | 0.5 | 0.5 | 0.5 | 0.2 | 0.4 | - |
| Network encode | 0.0 | 0.0 | 0.1 | 0.0 | 0.0 | 0.0 | 0.1 | 0.1 | - |
| Chunk pipeline/dispatch | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | 1.3 | 2.0 | - |

Read the rows with inlining in mind, as before. Two names moved between stages without the
work moving: the aquifer second pass's `AnchorCandidates::nearest_two` (4.2 % self at one
worker) is classified under density graph because the helper's path says `density`, not
`aquifer`; and the surface second pass renamed `evaluate_condition` to
`evaluate_condition_prepared` (still surface) and the zoom to `pick_cell_rows_all` (still
biome). With that in mind the second batch shrank noise (19.1 -> 13.0 % at one worker), surface
at four workers (8.9 -> 5.0 %) and features a little; block writes (21.1 / 23.3 %) and the
density/sampler group are still the largest.

### Top 25 functions by self time, pregen r32, 1 worker

| Share | Function |
|---|---|
| 8.2 % | `SurfaceGenerator::evaluate_condition_prepared` |
| 5.4 % | `Option<&u32>::copied` (palette reads, 4.8 points in `PalettedContainer::value_of_raw`) |
| 5.3 % | `feature::underground::do_place_ore` |
| 4.2 % | `AnchorCandidates::nearest_two` (aquifer anchor search) |
| 4.1 % | `biome_zoom::pick_cell_rows_all` |
| 4.0 % | `PalettedContainer::grow_flat` (inside `set_many`) |
| 3.7 % | `Sampler::value` |
| 2.9 % | `GradientNoise::add_to_volume_with` (SmearedPerlin closure) |
| 2.8 % | `sampler::interpolate_blocks` |
| 2.6 % | `Beardifier::sample_unchecked` |
| 2.6 % | `BitStorage::get` |
| 2.1 % | `Sampler::volume` |
| 2.0 % | `GradientNoise::add_to_volume_with` (Perlin closure) |
| 2.0 % | `GradientNoise::grad_dot` |
| 1.7 % | `noise::lerp` |
| 1.6 % | `LightNibble::layer` |
| 1.3 % | `BitStorage::locate` |
| 1.3 % | `climate::RTreeNode::visit` |
| 1.1 % | `PalettedContainer::get` |
| 1.1 % | `GradientNoise::permute` |
| 1.1 % | `<usize as SliceIndex<[f64]>>::index` |
| 1.1 % | `climate::parameter_distance` |
| 1.1 % | `carver::apply_mask` |
| 1.0 % | `climate::Parameter::distance` |
| 1.0 % | `malloc` |

The 4-worker cell reorders this list around a different mix: `ChunkNoise::compute_substance`
4.1 %, `evaluate_condition_prepared` 4.1 %, `block_flags` 4.0 % (the block flag table the
surface and light passes read), `noise::lerp` 3.8 %,
`BitStorage::get` 3.3 %, `do_place_ore` 3.3 %, `Beardifier::sample` 3.1 %,
`SliceIndex<[Operation]>::get` 2.8 % (the surface program), `BitStorage::locate` 2.7 %,
`pick_cell_rows_all` 2.6 %, `Option<&u32>::copied` 2.5 %, `ColumnBiomes::get` 2.5 % and
`ColumnBiomes::new` 2.1 %. The aquifer anchor cache is 0.2 % there against 4.2 % at one
worker, and the per-block chunk-position and block-run comparisons (`ChunkPos::eq` 1.4 %,
`NonNull<BlockRun>::eq` 1.5 %) show up only at four workers.

### What is left, re-ranked

Ceilings are the share of chunk CPU the idea could remove if it removed its whole measured
group (innermost-match stage, or the named inclusive frame where inlining breaks the stage).
They are upper bounds, not expected wins. The view column is not measured this round.

| Rank | Candidate | Ceiling w1 / w4 | Why it sits here |
|---|---|---|---|
| 1 | Remaining section/palette write and read path | 21.1 / 23.3 % | Still the largest stage. `PalettedContainer` is 15.0 % inclusive at one worker, `BitStorage` 5.8 %, `Section::set_block` 6.8 %, `set_many` 4.1 % with `grow_flat` 4.0 % self (palette growth inside the batched terrain fill), and the palette read alone is 4.8 % in `Option<&u32>::copied` under `value_of_raw`. The second pass's A/B won only 1.4-2.2 %, so most of the ceiling is untouched. |
| 2 | Surface rules: the per-block condition walk | 9.1 / 5.0 % | `evaluate_condition_prepared` is the largest single self function (8.2 % at one worker, 4.1 % at four) after the memoized second pass; `block_biome` is 8.8 / 10.9 % inclusive and the surface program (`SliceIndex<[Operation]>::get`) 2.8 % self at four. |
| 3 | Features/decoration, ore placement | 12.6 / 9.9 % | `place_ore` is 12.3 / 8.1 % inclusive and `do_place_ore` 5.3 / 3.3 % self. The features batch was kept (3.1-5.5 % A/B) but ore is still the third self function at one worker: the remaining cost is the per-block rule matching and the vein writes. |
| 4 | Biome fill, search and zoom | 10.1 / 14.5 % | The second pass won 1.3-1.6 % in two cells, yet the stage is still 10-15 %: `RTreeNode::visit` 3.4 / 4.6 % inclusive, `parameter_distance` 2.1 / 3.1 %, `pick_cell_rows_all` 4.2 / 2.7 % inclusive, `stored_noise_biome` 3.9 / 4.7 % inclusive (the surface pass resolving other chunks' fills, inside `block_biome`), `ColumnBiomes::get` 2.5 % self plus `ColumnBiomes::new` 2.1 % at four workers. |
| 5 | Aquifer: anchor search | 6.3 / 6.4 % (`compute_substance` inclusive) | The second pass won 2.1-2.7 %; what is left is `AnchorCandidates::nearest_two` at 4.2 % self at one worker (0.2 % at four): the 12-cell search is rebuilt every 12 blocks in Y and 16 in X/Z and each block still ranks its candidates. |
| 6 | Density sampler and interpolation structure | 13.1 / 8.4 % (stage, includes the aquifer helper) | `Sampler::volume` is 22.7 / 22.0 % inclusive, `interpolate_blocks` 11.2 / 10.2 %, `Sampler::value` 5.9 % inclusive. A1 column plans are in place and B5 corner sharing measured slower and was dropped, so this is the per-block interpolation and sampler dispatch around the noise, not a missing invariant. |
| 7 | Structure starts/references | 4.3 / 5.8 % | The start-cache lookups cost more at four workers than in the previous profile (4.2 -> 5.8 %); the per-chunk start cache is the idea. |
| 8 | Allocation/free | 3.9 / 3.1 % | `malloc` 1.0 %, `free` 0.8 %, `cfree` 0.7 % self at one worker. Buffer reuse is the only idea and the temporary-density-storage experiment was already dropped. |
| 9 | Light engine | 3.0 / 3.0 % | `LightNibble::layer` alone is 1.6 % self at one worker; B6 (light by fixed point) is the remaining idea. It is small in pregeneration and was smallest in the view. |
| 10 | Serialization/compression/region IO | 2.1 / 1.1 % | libdeflate is in and the four-worker share halved; the save side is no longer a target. |
| 11 | Beardifier | 3.3 / 4.9 % inclusive | `sample_unchecked` 2.6 % self at one worker, `sample` 3.1 % at four: structure contributions inside the terrain density, only reachable by a structural change to how it is sampled. |
| 12 | Carvers | 2.3 / 2.0 % | `apply_mask` 1.1 % self; small. |
| 13 | Chunk pipeline/dispatch in the view | not measured | The previous view profile had it at 2.0 %; this round's view cell is missing, so it keeps the previous number. |

Not ranked here, studied by another team, share only: the noise octaves (SIMD across X/Z
lanes, B4) are 28.4 / 28.9 % inclusive in `NoiseGenerator::fill`, with 10.0 % self in
`plank_worldgen::noise` leaves plus 1.7 % in `noise::lerp` at one worker (5.0 % plus 3.8 % at
four). Tick snapshot/precompute ideas do not appear in this chunk profile; the only wait
share is 0.2 % (locks/waits/idle), measured in the separate tick and network profile.

## 2026-12-16 - Noise volume loop, specialized shape

Code under test: `perf/volume` from `integ/perf` at `62571e2b` (candidate `761f915a`,
reverted in `29674244`). Dropped: no cell beat its noise band in a consistent direction.
The work stays on `wip/perf/volume`.

### What was built

`GradientNoise::add_to_volume_with` is the hottest noise path, and 95.3 % of the sampled
noise volume points come from one volume shape: the interpolation-cell grid of a
16x384x16 chunk at cell sizes 4/8/4, 5x49x5 samples at block steps 4/8/4. `PerlinNoise`
and `SmearedPerlinNoise` now dispatch exactly that shape to a scalar specialization and
keep the general loop for every other shape.

The specialization keeps the general loop's arithmetic, operation for operation: the same
per-Y lattice inputs, the same per-column lattice-Y cell cache, the same eight corner
gradients in vanilla's corner order, the same `lerp3` tree and the same amplitude
multiply-add, with no fused operations and no reassociation. Only the loop structure
changes: the extents and steps are constants, so each column is a fixed 49-sample chunk of
the buffer (no per-sample bounds check); the per-X, per-Y and per-Z lattice inputs are
computed once per volume; the four X/Y lattice permutations of a run of equal lattice Y
are computed once and shared by the five Z columns; and the corner gradients are read
from a float copy of the gradient table instead of converting the integer one per corner.

Exactness was proven before measuring: a unit property test over 2,000 random and
adversarial volumes compares the specialization with the general loop bit for bit
(random permutation tables and offsets, plain and smeared noise, farlands and wrap-boundary
block coordinates, zero/negative/extreme scales, random and non-zero starting buffers);
the full `plank-worldgen` suite passes, worldgen goldens included, and no golden was
regenerated.

### Numbers

Server A/B (shared kit, 3 blocks, duplicate baseline, no Paper), CPU per chunk,
candidate / baseline, median [min-max], paired inside each block:

| Cell | Base ms/chunk | Cand / base | Noise band |
|---|---:|---:|---:|
| view r32, 1 worker | 16.73 | 0.998 [0.992-1.028] | 0.9 % |
| view r32, 4 workers | 25.34 | 1.002 [0.998-1.004] | 1.1 % |
| bulk r32, 1 worker | 15.04 | 1.000 [0.997-1.001] | 0.5 % |
| bulk r32, 4 workers | 20.85 | 0.995 [0.993-1.004] | 0.3 % |

Wall time and peak RSS stay within their bands, the view chunk sets are identical across
variants, and every coordinate of the 65x65 bulk square reopened `minecraft:full` with no
extras.

Inlining was checked in the built binaries, which are stripped: comparing function extents
from `.eh_frame` between the base and candidate builds, the only changed functions are the
two volume wrappers, which grow from 4,440 / 4,209 bytes to 10,472 / 9,420 bytes, plus one
new 776-byte function; no function shrank. The specialization is therefore inlined into the
wrappers and the general loop was not outlined, unlike the earlier AVX2 attempt.

### Decision

Dropped. No cell beats its noise band with the same direction in every block: the three
other cells are within noise and their directions differ, and although bulk w4 reads
0.995 against a 0.3 % band, its per-block range crosses 1.0, so it is not a consistent
win. A same-binary probe of the specialization against the general loop was only about
5-8 % faster at best, which over the 4-7 % wrapper share is at most a few tenths of a
percent of server CPU: below what this A/B can resolve. The general loop is already tight
(the per-sample lerp arithmetic dominates), so the shape specialization has no headroom
left that is worth keeping.

## 2026-12-16 - Density interpolation

Code under test: `perf/interp`, branched from `integ/perf` at `e9b5d7da`. The folded stacks are
the two pregeneration cells of the 2026-12-15 re-profile (`data/reprofile2/out/pregen-w1.folded`
and `pregen-w4.folded`, 12,806 and 13,675 samples). Seed 1234567, structures on, the same
radius-32 cells as the profile above.

### The callers of `Sampler::value`

A chunk volume is 16x384x16 = 98,304 blocks; its interpolation corner grid is 5x49x5 = 1,225
samples (1.25 % of the blocks). The table splits the value-path stacks by call site and by the
region over which the answer is already fixed. Shares are inclusive samples of the whole cell;
the aquifer row is listed for completeness but is out of scope. The folded stacks are
symbol-based, so a `Sampler::value` inlined into `naive_volume` appears as `naive_volume`; the
beardifier row therefore uses the `Beardifier::sample*` frames as well as the `naive_volume`
inclusive share. Rows with a nested call site overlap the rows they are inside.

| Call site | How often | w1 share | w4 share | Already known for |
|---|---|---:|---:|---|
| `naive_volume` -> `Sampler::value`, Beardifier (and Distance) side of the root add | once per block of a block-step volume (98,304 per chunk) | 775 (6.05 %) incl.; `Beardifier::sample*` 417 (3.26 %) | 1,027 (7.51 %) incl.; `Beardifier::sample*` 668 (4.88 %) | zero at every block outside the affected box, and for the whole chunk when the beardifier is empty |
| `ClimateSampler::target` -> `Sampler::value` (6 outputs) | once per quart cell (1,536 per chunk, 9,216 calls) | 241 (1.88 %) | 309 (2.26 %) | temperature, vegetation, continents, erosion, ridges and the offset term of depth: the whole column. Only depth's Y gradient varies |
| `SamplerContext::value_cached` -> input | once per cache miss at a position | 116 (0.91 %) | 111 (0.81 %) | the cache cell or volume itself; a hit is the reuse |
| `SamplerContext::sliced_y` -> input (nested, `by_column`) | once per column, or once per sample without it | 50 (0.39 %) | 79 (0.58 %) | the whole block column |
| recursive `Sampler::value` (nested) | once per child node per parent sample | 100 (0.78 %) | 150 (1.10 %) | the same position as the parent |
| aquifer `surface_level` / `compute_fluid` / `pressure` | once per quart column or aquifer cell | 173 (1.35 %) | 196 (1.43 %) | the quart column or cell, in a `HashMap`; aquifer, not this task |
| `find_surface` -> `Sampler::value` | once per probe Y | 14 (0.11 %) | 6 (0.04 %) | nothing; genuinely per-Y |
| `sample_uncached` (`biome_at`, spawn) | per point, no column context | 26 (0.20 %) | 25 (0.18 %) | nothing, but a climate caller could pass a column context |
| `interpolate_blocks` (not a value caller) | one corner volume per interpolated node, then every block | 1,439 (11.24 %) incl., 352 (2.75 %) self | 1,391 (10.17 %) incl., 295 (2.16 %) self | each cell's corners are read once and the same four corner values serve the whole cell; no per-block corner read is repeated |

### What the table shows

The per-sample value calls come in three kinds. The largest is the beardifier side of the
root add: it is sampled once per block of the whole chunk volume although its contribution is
exactly zero outside the affected box, and exactly zero for every block of the chunk when the
beardifier is `EMPTY` (all chunks with no nearby terrain-adapting structure). The second is
the climate sampler, where five of the six outputs and the offset term of the sixth are already
fixed for the whole column; the per-column cache has the values, but every quart cell still
pays six dispatches and six column-cache lookups to read them. The third kind is genuine 3D
work that no reuse can remove: the beard kernel inside the affected box, the aquifer's surface
level and the surface probes.

`interpolate_blocks` itself is not a repeated-work problem: it samples its corner volume once
and every block is written once from the same four corners, with six lerps per eight-block
group. Its self share is the write and step loop. Cross-chunk corner sharing (B5) already
measured slower and was dropped, and A1 column plans are in place, so the only changes this
analysis supports are in the two repeated value paths above.

### Kept: the beardifier volume skips its empty space (commit `b20feb51`)

The root density add samples its beardifier side once per block of the block-step volume
(98,304 blocks per chunk) through `Sampler::value`, which dispatches to
`Beardifier::sample`. That sample is exactly zero outside the affected box and for
`EMPTY`, which covers every chunk with no nearby terrain-adapting structure. The volume
now zeroes its output once and samples only the blocks inside the affected box, in the
same y-fastest order; the `Distance` side keeps the per-block path because it has no empty
region.

Exactness: a unit test builds 400 pseudo-random beardifiers (empty, with and without an
affected box, with rigid pieces and junctions, both projections) and compares the new
volume with the old per-block `Sampler::value` loop bit for bit, over block-step, 4/8/4 and
single-sample volumes at negative and positive coordinates. The `plank-worldgen` suite
(worldgen goldens for seeds 0 and 1234567 in all three dimensions) passes, and the chunk
sets and 65x65 bulk squares are identical and complete in every measurement below.

Incremental A/B against `e9b5d7da` (the branch point), 3 blocks, duplicate baseline:

| Cell | Base ms/chunk | Candidate ms/chunk | Candidate / base | Noise band |
|---|---:|---:|---:|---:|
| view r32, 1 worker | 16.87 | 16.32 | 0.968 [0.948-0.979] | 0.6 % |
| view r32, 4 workers | 25.55 | 24.63 | 0.964 [0.958-0.966] | 0.4 % |
| bulk r32, 1 worker | 15.12 | 14.63 | 0.968 [0.968-0.969] | 0.4 % |
| bulk r32, 4 workers | 20.86 | 20.10 | 0.960 [0.958-0.965] | 0.3 % |

All four cells beat their noise band with the same direction in every block: 3.2-4.0 % less
CPU per chunk, wall time follows (0.957-0.970), peak RSS stays within its band (ratios
0.998-1.002).

### Kept: one sample per biome column (commit `818082d1`)

`ClimateSampler::target` evaluates all six climate outputs at every quart cell, so at each
of the 96 quart Y values of a chunk's 16 columns, five outputs (temperature, vegetation,
continents, erosion, ridges) went through the full `Sampler::value` dispatch and their
per-column cache lookups again to return a value that cannot change with Y; only depth has
a Y term. The sampler now also exposes the column: it samples the outputs that provably
ignore Y once at `y = 0`, and `MultiNoiseBiomeSource::fill_chunk` reads those values at
every quart Y while still sampling depth at each cell. The biome search order is unchanged.

Exactness: the biome test now compares the column path with the uncached point sampler
(`NoiseRouter::climate_target`) bit for bit, for all seven built-in settings at two seeds
and five chunk positions including far negative and positive columns and quart Y from -16
to 80; the existing per-chunk biome golden for vanilla 26.3 also passes. The
`plank-worldgen` suite passes.

Incremental A/B against the beardifier commit, 3 blocks, duplicate baseline, two
independent runs:

| Run | Cell | Base ms/chunk | Candidate ms/chunk | Candidate / base | Noise band |
|---|---|---:|---:|---:|---:|
| 1 | view r32, 1 worker | 16.10 | 16.03 | 1.000 [0.995-1.000] | 1.2 % |
| 1 | view r32, 4 workers | 24.57 | 24.19 | 0.990 [0.985-0.993] | 0.5 % |
| 1 | bulk r32, 1 worker | 14.58 | 14.47 | 0.998 [0.992-0.998] | 0.4 % |
| 1 | bulk r32, 4 workers | 20.07 | 19.85 | 0.992 [0.989-0.992] | 0.8 % |
| 2 | view r32, 1 worker | 16.19 | 16.12 | 0.996 [0.983-0.997] | 1.0 % |
| 2 | view r32, 4 workers | 24.59 | 24.24 | 0.988 [0.981-0.991] | 0.3 % |
| 2 | bulk r32, 1 worker | 14.57 | 14.52 | 0.994 [0.994-0.996] | 0.3 % |
| 2 | bulk r32, 4 workers | 20.14 | 19.98 | 0.992 [0.991-0.995] | 0.4 % |

Run 1 measured `874c5fb2`; run 2 measured the final `818082d1`, whose only difference is
the lint-required iterator form of the same 4x4 column loop (no operation changed). Both
4-worker cells and, in run 2, bulk 1-worker beat their band with the same direction in
every block; view 1-worker is within noise in both runs (0.4 % lower in run 2). Wall time
follows CPU (0.988-0.993 in run 2). For the final commit every
median peak RSS ratio is inside its band (run 2: 1.001, 1.000, 1.000 and 1.005 against 0.6,
0.2, 0.1 and 0.7 %). Run 1, on the earlier form of the loop, read 1.003 against 0.2 % in the
view at 4 workers (about 1 MiB of 607); the final commit does not repeat it.

### No third change

The table's remaining work is genuine per-block 3D evaluation that no reuse removes: the
beard kernel inside the affected box, `Distance`, the aquifer's surface level and the
surface probes. `interpolate_blocks` already reads each corner once and writes each block
once, B5 corner sharing was measured slower, and A1 column plans are in place, so a third
change would not remove repeated work the table shows. The two changes above are the whole
of this task.

## 2026-12-16 - Chunk generation after the third batch, against Paper

The whole batch at once: density interpolation (beardifier volume, climate per column) and the
third section pass (column reads, first palette growth, surface lookahead). Base `52e24f07`,
candidate `8ee461e0`, the same base binary rerun as duplicate, and Paper 26.3 in every block;
shared A/B kit, 3 blocks on fresh 6-vCPU VMs, 4-logical-CPU server budget, fresh worlds, seed
1234567. Median [min-max] of the ratios inside each block; the band is the largest
`|duplicate / base - 1|`.

| Cell | Base ms/chunk | Now ms/chunk | Paper ms/chunk | Now / base CPU | Band |
|---|---:|---:|---:|---:|---:|
| view r32, 1 worker | 16.76 | 15.74 | 32.79 | 0.939 [0.928-0.944] | 2.8 % |
| view r32, 4 workers | 25.43 | 23.81 | 42.28 | 0.936 [0.934-0.939] | 0.6 % |
| bulk r32, 1 worker | 15.00 | 14.18 | 24.30 | 0.946 [0.945-0.970] | 3.7 % |
| bulk r32, 4 workers | 20.83 | 19.59 | 33.45 | 0.940 [0.939-0.941] | 1.0 % |

Against Paper (last chunk for the view, wall time for the bulk cells):

| Cell | Now / Paper CPU | Now / Paper time | Now / Paper peak RSS |
|---|---:|---:|---:|
| view r32, 1 worker | 0.483 [0.480-0.485] | 0.668 [0.662-0.668] | 0.087 |
| view r32, 4 workers | 0.563 [0.557-0.565] | 0.543 [0.535-0.547] | 0.090 |
| bulk r32, 1 worker | 0.588 [0.584-0.606] | 0.847 [0.833-0.848] | 0.050 |
| bulk r32, 4 workers | 0.586 [0.585-0.587] | 0.643 [0.641-0.647] | 0.074 |

Every cell is beyond its band with the same direction in every block, and time follows CPU
(0.929-0.946 of the base). The chunk sets are identical across variants and both bulk squares
are complete.

Peak RSS is 0.999-1.003 of the base and inside its band in three cells. In the view at 1 worker
it is 1.006 [1.001-1.006] against a 0.4 % band, about 3 MiB on 589 and above the base in every
block. No single change showed it when measured alone, and its cause was not looked for.

## 2026-12-16 - Tick and network profile, after the first tick batch

Re-profile of the server tick and network after the first tick batch, and the ranking of what
is left. Two trees, profiled on the same fresh VM per block:

- **A** = `integ/perf` at `1a03596e`.
- **B** = `ef38dab9`, the held queue change `93226ca0` ("hand one queue item per flush to the
  writer") on top of `e9b5d7da`. A also carries the later interpolation merge (`818082d1`,
  `b20feb51`, world generation only) that B does not have; for the mobs workload the two
  trees differ by the queue change alone. B was on hold when this profile was taken; it was
  kept later.

Machine: a 6-vCPU Linux cloud VM (AMD EPYC 9J14, 3 cores with 2 SMT threads each), the server
pinned to a 4-logical-CPU budget and the bench client to the remaining core. Two blocks on two
fresh VMs, tree order A then B in block 1 and B then A in block 2.

Method (the method of the 2026-12-15 tick and network profile, reused):
- `perf` is unavailable in the measurement VM, so this uses the benchmark-only in-process
  sampler: pprof-rs at 199 Hz of process CPU time (`SIGPROF`/`ITIMER_PROF`), unwinding through
  frame pointers, behind a `profiler` feature of `plank-server`. `SIGUSR1` starts it and
  `SIGUSR2` writes the folded stacks, so each window brackets one workload. The patch is
  applied inside the VM only and never committed; the shipped binary has neither the feature
  nor the knob.
- Workloads, same settings as the first tick profile: `mobs-2200` (canonical fixture, 25 bots,
  view 8 / simulation 6, 120 s warm-up, 120 s window) and the 50-bot exploration (explore
  plan on that fixture's terrain, view and simulation 10, the window starts when the server is
  up so the join and chunk-send burst and the first walk are in it, 85 s). Every server runs
  on the same 4-CPU budget.
- The kernel's CPU counter is read from `/proc/<pid>/stat` (whole process) and every
  `/proc/<pid>/task/<tid>/stat` (per thread) at the `SIGUSR1` and `SIGUSR2` boundaries of
  every cell, next to the sample count. Coverage is `samples / (199 Hz x process CPU s)`.
  One cell covers less than 95 %: `mobs-2200`, tree A, block 2, at 94.5 % (its numbers below
  are marked). All other cells are 96.8-100.4 %.
- Stage rows use the kit's `analyze-prof.py` partition (each sample counts once, for the
  innermost matching frame). The tick-thread column is the same partition on the samples of
  the `Server thread` alone. The two blocks of a tree are merged for the stage and function
  tables; the CPU table keeps every block.

### CPU per tick, from the kernel counter

`CPU ms/tick` is process CPU over the window divided by `wall x 20`: the server holds 20 TPS
(the mobs runs averaged 33.7-43.7 ms per tick, the exploration runs reported 20 TPS). This is a profile window, not a
matched A/B: no duplicate baseline was run, so the block spread is the only noise estimate.

| Workload | Tree | Block | Wall s | Process CPU s | Samples | Coverage | CPU ms/tick |
|---|---|---:|---:|---:|---:|---:|---:|
| mobs | A | 1 | 120.14 | 144.06 | 27,743 | 96.8 % | 59.96 |
| mobs | A | 2 | 120.14 | 109.68 | 20,624 | 94.5 % (<95 %) | 45.65 |
| mobs | B | 1 | 120.14 | 105.98 | 20,751 | 98.4 % | 44.11 |
| mobs | B | 2 | 120.13 | 91.29 | 18,208 | 100.2 % | 38.00 |
| explore | A | 1 | 85.13 | 63.39 | 12,372 | 98.1 % | 37.23 |
| explore | A | 2 | 85.13 | 57.76 | 11,307 | 98.4 % | 33.92 |
| explore | B | 1 | 85.14 | 61.32 | 11,917 | 97.7 % | 36.01 |
| explore | B | 2 | 85.13 | 58.02 | 11,595 | 100.4 % | 34.08 |

Pooled over the two blocks: mobs A 52.80 ms/tick (coverage 95.8 %, block 2 at 94.5 %), mobs B
41.05 (99.2 %), explore A 35.58 (98.2 %), explore B 35.04 (99.0 %). The same tree moves
5-24 % between blocks (mobs A 59.96 -> 45.65, mobs B 44.11 -> 38.00; the run's own average
MSPT moved 43.65 -> 36.31 ms and 37.92 -> 33.71 ms), so only the direction of a tree
difference is usable here: B is cheaper in `mobs-2200` in both orders (paired B/A 0.736 in
block 1 and 0.832 in block 2), while the exploration is flat (0.967 and 1.005). The
confirmation A/B of the queue change (same candidate, matched blocks) measured 0.784
[0.783-0.816] CPU per tick in `mobs-2200` and 0.966 [0.960-0.978] in the exploration; this profile is consistent with the
direction of that result and does not replace it.

### Thread split, from the kernel counter

Pooled over the two blocks, share of the process's CPU. Tick thread = `Server thread`;
writers = the network writer thread (`Netty Server IO`); generation = the chunk-generation
workers; chunk I/O = the chunk save/load workers. Others are ~0.1 % or less each (tracing
appender, the profiler thread itself, signal handling, auth and file threads).

| Workload | Tree | Process CPU s | Tick thread | Writers | Generation | Chunk I/O | Other |
|---|---|---:|---:|---:|---:|---:|---:|
| mobs | A | 253.7 | 77.6 % | 22.3 % | 0.0 % | 0.0 % | 0.0 % |
| mobs | B | 197.3 | 91.0 % | 9.0 % | 0.0 % | 0.0 % | 0.0 % |
| explore | A | 121.2 | 40.2 % | 23.4 % | 33.1 % | 2.6 % | 0.5 % |
| explore | B | 119.3 | 39.1 % | 22.2 % | 35.3 % | 2.8 % | 0.4 % |

The queue change is visible here: in `mobs-2200` the writer thread is 22.3 % of process CPU
on A and 9.0 % on B, and the tick thread's own CPU is also lower on B (196.9 s against
179.5 s pooled). In the exploration the split is the same on both trees: about 40 % tick
thread, a third generation workers, a fifth writers, 3 % chunk I/O.

### Stage shares

`mobs-2200`, tree A (both blocks merged; block 2 covers 94.5 %, so every number of this
column carries that): 48,367 samples.

| Stage | Process samples | Process % | Tick samples | Tick % |
|---|---:|---:|---:|---:|
| physics/collision | 10,171 | 21.0 % | 10,171 | 26.5 % |
| entity tracking/pairing | 7,610 | 15.7 % | 7,610 | 19.9 % |
| entity AI/pathing | 7,163 | 14.8 % | 7,163 | 18.7 % |
| other | 6,554 | 13.6 % | 4,786 | 12.5 % |
| packet queue/broadcast | 5,046 | 10.4 % | 3,007 | 7.8 % |
| chunk send: write | 2,656 | 5.5 % | 0 | 0.0 % |
| locks/waits/scheduler | 2,487 | 5.1 % | 0 | 0.0 % |
| level inputs (obstacles, player facts) | 2,095 | 4.3 % | 2,095 | 5.5 % |
| scans over players/entities | 1,476 | 3.1 % | 1,476 | 3.9 % |
| allocation | 1,036 | 2.1 % | 1,022 | 2.7 % |
| compress | 840 | 1.7 % | 0 | 0.0 % |
| player tick/movement | 377 | 0.8 % | 377 | 1.0 % |
| I/O and storage | 366 | 0.8 % | 126 | 0.3 % |
| chunk ticking/random ticks | 277 | 0.6 % | 277 | 0.7 % |
| light | 171 | 0.4 % | 171 | 0.4 % |
| chunk send: encode | 36 | 0.1 % | 36 | 0.1 % |
| block updates | 6 | 0.0 % | 6 | 0.0 % |

`mobs-2200`, tree B: 38,959 samples, coverage 99.2 %.

| Stage | Process samples | Process % | Tick samples | Tick % |
|---|---:|---:|---:|---:|
| physics/collision | 9,490 | 24.4 % | 9,490 | 26.5 % |
| entity AI/pathing | 7,270 | 18.7 % | 7,270 | 20.3 % |
| entity tracking/pairing | 6,617 | 17.0 % | 6,617 | 18.5 % |
| other | 6,184 | 15.9 % | 5,931 | 16.6 % |
| level inputs (obstacles, player facts) | 2,418 | 6.2 % | 2,418 | 6.8 % |
| chunk send: write | 2,091 | 5.4 % | 0 | 0.0 % |
| scans over players/entities | 2,055 | 5.3 % | 2,055 | 5.7 % |
| packet queue/broadcast | 732 | 1.9 % | 674 | 1.9 % |
| compress | 628 | 1.6 % | 0 | 0.0 % |
| allocation | 521 | 1.3 % | 509 | 1.4 % |
| player tick/movement | 391 | 1.0 % | 391 | 1.1 % |
| light | 173 | 0.4 % | 173 | 0.5 % |
| chunk ticking/random ticks | 158 | 0.4 % | 158 | 0.4 % |
| locks/waits/scheduler | 153 | 0.4 % | 1 | 0.0 % |
| chunk send: encode | 43 | 0.1 % | 43 | 0.1 % |
| I/O and storage | 34 | 0.1 % | 19 | 0.1 % |
| block updates | 1 | 0.0 % | 1 | 0.0 % |

50-bot exploration, tree A: 23,679 samples, coverage 98.2 %.

| Stage | Process samples | Process % | Tick samples | Tick % |
|---|---:|---:|---:|---:|
| world generation | 8,316 | 35.1 % | 1 | 0.0 % |
| compress | 4,512 | 19.1 % | 0 | 0.0 % |
| chunk ticking/random ticks | 2,561 | 10.8 % | 2,384 | 25.9 % |
| level inputs (obstacles, player facts) | 1,546 | 6.5 % | 1,546 | 16.8 % |
| scans over players/entities | 1,068 | 4.5 % | 1,068 | 11.6 % |
| entity tracking/pairing | 1,050 | 4.4 % | 1,049 | 11.4 % |
| other | 1,035 | 4.4 % | 668 | 7.3 % |
| light | 638 | 2.7 % | 634 | 6.9 % |
| physics/collision | 523 | 2.2 % | 520 | 5.6 % |
| packet queue/broadcast | 468 | 2.0 % | 306 | 3.3 % |
| player tick/movement | 434 | 1.8 % | 434 | 4.7 % |
| I/O and storage | 380 | 1.6 % | 24 | 0.3 % |
| allocation | 345 | 1.5 % | 325 | 3.5 % |
| chunk send: write | 332 | 1.4 % | 33 | 0.4 % |
| locks/waits/scheduler | 218 | 0.9 % | 2 | 0.0 % |
| chunk send: encode | 180 | 0.8 % | 168 | 1.8 % |
| entity AI/pathing | 69 | 0.3 % | 38 | 0.4 % |
| block updates | 3 | 0.0 % | 3 | 0.0 % |
| spawning | 1 | 0.0 % | 1 | 0.0 % |

50-bot exploration, tree B: 23,512 samples, coverage 99.0 %.

| Stage | Process samples | Process % | Tick samples | Tick % |
|---|---:|---:|---:|---:|
| world generation | 8,821 | 37.5 % | 1 | 0.0 % |
| compress | 4,288 | 18.2 % | 0 | 0.0 % |
| chunk ticking/random ticks | 1,833 | 7.8 % | 1,662 | 18.3 % |
| level inputs (obstacles, player facts) | 1,594 | 6.8 % | 1,594 | 17.5 % |
| scans over players/entities | 1,139 | 4.8 % | 1,139 | 12.5 % |
| other | 1,038 | 4.4 % | 781 | 8.6 % |
| packet queue/broadcast | 969 | 4.1 % | 888 | 9.8 % |
| entity tracking/pairing | 738 | 3.1 % | 738 | 8.1 % |
| light | 651 | 2.8 % | 647 | 7.1 % |
| physics/collision | 568 | 2.4 % | 563 | 6.2 % |
| player tick/movement | 486 | 2.1 % | 486 | 5.3 % |
| I/O and storage | 362 | 1.5 % | 21 | 0.2 % |
| chunk send: write | 299 | 1.3 % | 34 | 0.4 % |
| allocation | 277 | 1.2 % | 264 | 2.9 % |
| chunk send: encode | 240 | 1.0 % | 224 | 2.5 % |
| locks/waits/scheduler | 136 | 0.6 % | 1 | 0.0 % |
| entity AI/pathing | 66 | 0.3 % | 35 | 0.4 % |
| block updates | 7 | 0.0 % | 7 | 0.1 % |

The exploration window starts at server up, and how much of the join burst falls inside it varies
between runs: packet queue/broadcast is 2.0 % in tree A but 4.1 % in tree B, and chunk ticking is
10.8 % against 7.8 % - the same kind of variation the two blocks of one tree show (the
broadcast frame, inclusive: 0.4 % in block 1 vs 6.3 % in block 2 on B). Read the exploration shares as a range, not as a
tree difference.

### Top 25 functions by self time

`mobs-2200`, tree A (merged; block 2 at 94.5 % coverage):

| Share | Function | Nearest Plank owner |
|---:|---|---|
| 5.3 % | `eq` | `eq<ChunkPos>` |
| 5.0 % | `syscall` | `send<Inbound>` |
| 4.0 % | `get` | `move_up_out_of_solid<closure>` |
| 3.2 % | `atomic_sub<usize>` | `{closure#0}<{async_fn_env#0}>` |
| 2.8 % | `bounding_box` | `building_boxes::closure>` |
| 2.5 % | `malloc` | `encode_packet<MoveEntityPos>` |
| 2.4 % | `{closure#0}<closure>` | `for_each_chunk_state<closure>` |
| 2.3 % | `{closure#0}` | `map<StatePhysics>` |
| 2.2 % | `atomic_compare_exchange<u32>` | `lock<Outbound>>` |
| 2.0 % | `locate` | `in_level<()>` |
| 1.9 % | `cfree` | `drop<PathNode>` |
| 1.7 % | `of` | `call_once<Entity) ->` |
| 1.6 % | `{async_fn#0}` | `{closure#0}<{async_fn_env#0}>` |
| 1.6 % | `lowest_set_bit` | `find<ChunkPos>` |
| 1.5 % | `is_empty<(i32>` | `get<i32>` |
| 1.5 % | `update_viewers` | `in_level<()>` |
| 1.4 % | `copy_nonoverlapping<u8>` | `try_with<FrameCompressor>>` |
| 1.4 % | `atomic_compare_exchange<usize>` | `poll_inner<{async_fn_env#0}>` |
| 1.4 % | `tracked` | `in_level<()>` |
| 1.4 % | `{closure#2}` | `{closure#0}<PlayerFacts>` |
| 1.3 % | `mob_mut` | `in_level<()>` |
| 1.2 % | `__libc_realloc` | `and_then<&str>` |
| 1.2 % | `read<Outbound>` | `buffer_read<Outbound>` |
| 1.0 % | `clone` | `in_level<()>` |
| 1.0 % | `spec_eq<usize>` | `option::Option<Tag>` |

`mobs-2200`, tree B:

| Share | Function | Nearest Plank owner |
|---:|---|---|
| 7.4 % | `eq` | `{closure#0}<i32>` |
| 3.5 % | `get` | `in_level<()>` |
| 2.6 % | `cfree` | `{closure#0}<OwnedWriteHalf>>` |
| 2.5 % | `malloc` | `grow_one<LivingEvent>` |
| 2.5 % | `non_null<Global>` | `ptr<Global>` |
| 2.4 % | `__libc_realloc` | `grow_one<LivingFacts>` |
| 2.4 % | `is_some<RemovalReason>` | `is_none<RemovalReason>` |
| 2.2 % | `for_each_chunk_state<closure>` | `for_each_block_shape<closure>` |
| 2.1 % | `bounding_box` | `{closure#1}<Fn<(i32>` |
| 2.0 % | `from` | `for_each_chunk_state<closure>` |
| 2.0 % | `map<Entity>` | `update_activation::closure>` |
| 2.0 % | `lowest_set_bit` | `find<(i32>` |
| 1.9 % | `copy_nonoverlapping<u8>` | `with_player_living<Option<(i32>` |
| 1.8 % | `base_tick` | `in_level<()>` |
| 1.6 % | `is_empty<i32>` | `next<BlockPos>` |
| 1.6 % | `spec_eq<usize>` | `option::Option<Tag>` |
| 1.4 % | `{closure#0}` | `{closure#0}<BlockPos>` |
| 1.4 % | `as_ref<LeashData>` | `call_once<Entity)>` |
| 1.4 % | `{closure#0}<closure>` | `for_each_state<ChunkBlocks>` |
| 1.3 % | `equal_same_length<u8>` | `is_some_and<Attribute>` |
| 1.1 % | `atomic_sub<usize>` | `{closure#0}<OwnedWriteHalf>>` |
| 1.1 % | `write<[f64>` | `building_boxes::closure>` |
| 1.1 % | `atomic_load<u32>` | `state_table::closure>, !>` |
| 1.0 % | `locate` | `{closure#0}<LevelBlocks>` |
| 1.0 % | `clone` | `in_level<()>` |

50-bot exploration, tree A:

| Share | Function | Nearest Plank owner |
|---:|---|---|
| 8.0 % | `hc_matchfinder_longest_match` | `try_with<FrameCompressor>>` |
| 6.7 % | `as_slice<u16>` | `in_level<()>` |
| 4.1 % | `memcpy` | `try_with<FrameCompressor>>` |
| 2.6 % | `evaluate_condition_prepared` | `run_program<closure>` |
| 2.6 % | `__libc_realloc` | `map::Map<Values<u64>` |
| 2.4 % | `lerp` | `add_to_volume_with<closure>` |
| 2.2 % | `get` | `{closure#0}<LevelBlocks>` |
| 2.2 % | `hc_matchfinder_get_link` | `{async_block#2}<{async_block_env#1}>` |
| 2.2 % | `malloc` | `try_reserve_exact<String>` |
| 1.9 % | `hc_matchfinder_prepend` | `{async_block#2}<{async_block_env#1}>` |
| 1.7 % | `eq` | `eq<ChunkPos>` |
| 1.5 % | `cfree` | `drop_glue<LitGrid>` |
| 1.4 % | `block_flags` | `call_once<closure>` |
| 1.3 % | `copied<u32>` | `get<closure>` |
| 1.2 % | `run_program<closure>` | `{closure#0}<Chunk>` |
| 1.2 % | `parameter_distance` | `try_with<Vec<usize>` |
| 1.2 % | `syscall` | `in_level<()>` |
| 1.1 % | `{closure#0}` | `{closure#0}<usize>` |
| 1.1 % | `interpolate_blocks` | `zip<closure>` |
| 1.1 % | `fill_with<closure>` | `{closure#0}<Chunk>` |
| 1.0 % | `compute_substance` | `fill_with<closure>` |
| 1.0 % | `pick_cell_rows_all` | `{closure#0}<Chunk>` |
| 1.0 % | `eq<u8>` | `with_player_living<TickReport>` |
| 0.9 % | `locate` | `call_once<closure>` |
| 0.9 % | `add_to_volume_with<closure>` | `map<closure>` |

50-bot exploration, tree B:

| Share | Function | Nearest Plank owner |
|---:|---|---|
| 9.7 % | `lz_extend` | `try_with<FrameCompressor>>` |
| 5.6 % | `get` | `call_once<closure>` |
| 5.5 % | `hc_matchfinder_longest_match` | `{async_block#2}<{async_block_env#1}>` |
| 3.8 % | `as_ref<Section>>` | `inner<Section>` |
| 2.6 % | `__libc_realloc` | `map::Map<PlayerFacts>>` |
| 2.4 % | `evaluate_condition_prepared` | `run_program<closure>` |
| 2.1 % | `malloc` | `call_mut<SavedTick)>` |
| 1.9 % | `cfree` | `drop_glue<Identifier>` |
| 1.7 % | `{closure#0}` | `call_once<(usize)>` |
| 1.6 % | `lerp` | `call_once<closure>` |
| 1.4 % | `get<Operation>` | `get<Operation>` |
| 1.3 % | `value` | `get_or_insert_with<Vec<f32>` |
| 1.3 % | `interpolate_blocks` | `map<closure>` |
| 1.3 % | `deflate_flush_block` | `try_with<FrameCompressor>>` |
| 1.3 % | `run_program<closure>` | `{closure#0}<Chunk>` |
| 1.2 % | `eq` | `eq<u32>` |
| 1.1 % | `add_to_volume_with<closure>` | `map<closure>` |
| 1.1 % | `block` | `map_or<Chunk>` |
| 1.0 % | `visit` | `try_with<Vec<usize>` |
| 1.0 % | `substance` | `fill_with<closure>` |
| 1.0 % | `do_place_ore` | `call_once<closure>` |
| 1.0 % | `copy_nonoverlapping<u8>` | `try_with<FrameCompressor>>` |
| 1.0 % | `eq<u8>` | `and_then<&str>` |
| 1.0 % | `parameter_distance` | `try_with<Vec<usize>` |
| 0.9 % | `nearest_two` | `fill_with<closure>` |

Two caveats when reading the leaf names. First, one symbol can be the shared code of several
generic instantiations: `eq` appears with `eq<ChunkPos>`, `eq<i32>` and `eq<IndexEntry>` among
its callers in the same row. Second, the release build is fat LTO with one codegen unit, so a
small source change can move a name between leaves without the work moving - the exploration's
compression leaves split differently on A and B (`hc_matchfinder...` against `lz_extend`) even
though both are libdeflate in the writer. Compare stages and inclusive frames across trees, not
single leaf rows.

### What is left, ranked

Ceilings are sample shares, i.e. the share of process CPU (or of the tick thread) that a
change could remove if it removed the whole row. They are upper bounds from sample counts,
not measured CPU savings. Rows are ranked by the larger process share of the two trees
(ties by tick share). `other` is a long tail, not one candidate.

`mobs-2200`:

| Rank | What is left | A process | A tick | B process | B tick |
|---|---|---:|---:|---:|---:|
| 1 | Physics and collision (block reads, entity boxes, movement) | 21.0 % | 26.5 % | 24.4 % | 26.5 % |
| 2 | Entity AI and pathfinding | 14.8 % | 18.7 % | 18.7 % | 20.3 % |
| 3 | Entity tracking and pairing (`update_viewers`, `send_changes`) | 15.7 % | 19.9 % | 17.0 % | 18.5 % |
| 4 | Other (long tail: activation map, `base_tick`, leash data, ...) | 13.6 % | 12.5 % | 15.9 % | 16.6 % |
| 5 | Packet queue and broadcast (mostly gone on B) | 10.4 % | 7.8 % | 1.9 % | 1.9 % |
| 6 | Network write and compression (off the tick thread) | 7.2 % | 0.0 % | 7.0 % | 0.0 % |
| 7 | Level inputs (obstacle boxes, player facts) | 4.3 % | 5.5 % | 6.2 % | 6.8 % |
| 8 | Scans over players/entities | 3.1 % | 3.9 % | 5.3 % | 5.7 % |
| 9 | Locks, waits and scheduler (mutex/futex) | 5.1 % | 0.0 % | 0.4 % | 0.0 % |
| 10 | Allocation and free | 2.1 % | 2.7 % | 1.3 % | 1.4 % |
| 11 | Player tick and movement | 0.8 % | 1.0 % | 1.0 % | 1.1 % |
| 12 | Chunk ticking, light and block updates | 1.0 % | 1.1 % | 0.8 % | 0.9 % |

50-bot exploration:

| Rank | What is left | A process | A tick | B process | B tick |
|---|---|---:|---:|---:|---:|
| 1 | World generation (off the tick thread) | 35.1 % | 0.0 % | 37.5 % | 0.0 % |
| 2 | Compression and framing in the writers (off the tick thread) | 19.1 % | 0.0 % | 18.2 % | 0.0 % |
| 3 | Chunk ticking and random ticks | 10.8 % | 25.9 % | 7.8 % | 18.3 % |
| 4 | Level inputs (obstacle boxes, player facts) | 6.5 % | 16.8 % | 6.8 % | 17.5 % |
| 5 | Scans over players/entities | 4.5 % | 11.6 % | 4.8 % | 12.5 % |
| 6 | Entity tracking and pairing | 4.4 % | 11.4 % | 3.1 % | 8.1 % |
| 7 | Other (long tail) | 4.4 % | 7.3 % | 4.4 % | 8.6 % |
| 8 | Packet queue and broadcast | 2.0 % | 3.3 % | 4.1 % | 9.8 % |
| 9 | Light engine | 2.7 % | 6.9 % | 2.8 % | 7.1 % |
| 10 | Physics and collision | 2.2 % | 5.6 % | 2.4 % | 6.2 % |
| 11 | Player tick and movement | 1.8 % | 4.7 % | 2.1 % | 5.3 % |
| 12 | Chunk send: encode | 0.8 % | 1.8 % | 1.0 % | 2.5 % |
| 13 | I/O and storage (off the tick thread) | 1.6 % | 0.3 % | 1.5 % | 0.2 % |
| 14 | Allocation and free | 1.5 % | 3.5 % | 1.2 % | 2.9 % |
| 15 | Network write (off the tick thread) | 1.4 % | 0.4 % | 1.3 % | 0.4 % |
| 16 | Locks, waits and scheduler | 0.9 % | 0.0 % | 0.6 % | 0.0 % |
| 17 | Entity AI and pathfinding | 0.3 % | 0.4 % | 0.3 % | 0.4 % |

### Top five: callers, and what is repeated or unchanged since the last profile

Compared with the 2026-12-15 tick and network profile's top lists (mobs: `is_some<RemovalReason>`
6.9 %, tag-map closure 6.8 %, `eq<i32, i32>` slot lookups 6.6 %, futex `syscall` 5.1 %,
`copied<u32>` 3.5 %, ...; explore: `as_slice<u16>` 6.9 %, zlib `longest_match_help` 5.7 %,
`substance` 3.2 %, `fizzle_matches` 2.6 %, `evaluate_rule` 2.3 %, `as_ref<ArcInner<Section>>`
2.3 %).

`mobs-2200`, tree A:
- `eq` 5.3 %: callers `eq<ChunkPos>` 2,057, `eq<i32>` 377, `{closure#0}<u32>` 30, `eq<i64>`
  29. The chunk-position hash of block reads is the largest now; the entity-store slot key
  (`eq<i32, i32>`, 6.6 % before) is a minor caller. Repeated every tick, unchanged in kind.
- `syscall` 5.0 %: `futex_wait` 1,217, `notify_parked_local` 779, closure 220, scheduler 152,
  `futex_wake` 33. Futex waits and wakes of the writer and worker threads. Unchanged (5.1 %
  before) - this is the lock/queue half that the queue change targets.
- `get` 4.0 %: `get` 1,643 (section block reads), `block` 259, `first_ground_below` 11. The
  per-block section read behind physics; `copied<u32>` 3.5 % and `locate` 2.7 % were separate
  leaves before and are inlined here now. Repeated, unchanged in kind.
- `atomic_sub<usize>` 3.2 %: all from `fetch_sub`; the largest stacks are `drop<Outbound>`
  inside `send_bytes` -> `try_send<Outbound>` (922 on the tick thread), i.e. the refcount of
  every queued outbound message. Not in the previous top list; it is the cost the queue
  change removes (on B it is 1.1 %, under `OwnedWriteHalf`).
- `bounding_box` 2.8 %: `{closure#1}` 1,180 (entity boxes of the spatial candidate queries:
  `chunk_candidates` under `nearest_living`, `touch_pufferfish`), `building_entity_boxes` 144
  (the lazy obstacle list of `LevelBlocks`). Was 2.2 % (the obstacle list); repeated every
  tick, and the obstacle half is now lazy.

`mobs-2200`, tree B:
- `eq` 7.4 %: `eq<ChunkPos>` 1,295, `eq<i32>` 983, `eq<IndexEntry>` 255, `ne<ItemStack>` 184.
  Same leaf as A, both halves visible: block-read chunk lookup and the entity-store slot key.
  Repeated; unchanged in kind.
- `get` 3.5 %: `get` 1,240, `block` 108. Section reads; repeated, unchanged.
- `cfree` 2.6 %: `alloc::unix::dealloc` 671, `drop` 179, `drop_glue<TextComponent>` 50,
  `{async_fn#0}<OwnedWriteHalf>` 41. Freeing in the writer and the tick. Was 1.9 % ("dropping
  queued packets in the writer"); repeated, unchanged in kind.
- `malloc` 2.5 %: `grow_one<LivingEvent>`. Allocation; was 2.2 % (`TextComponent`). Repeated,
  unchanged in kind, different owner.
- `non_null<Global>` 2.5 %: `ptr<Global>` 530 and a vector growth 453. Was 2.5 %
  (`WrappedGoal` allocation in the goal selector); repeated, unchanged in kind.

50-bot exploration, tree A:
- `hc_matchfinder_longest_match` 8.0 %: all from `deflate_compress_lazy_generic`
  (libdeflate). Replaces the zlib leaves of the last profile (`longest_match_help` 5.7 %,
  `fizzle_matches` 2.6 %, `insert_string` 1.5 %, `tally_dist` 1.4 %): same work, the
  compression of chunk frames per connection in the writer tasks, now libdeflate (kept in
  `cad1a472`/`b7a9707b`). Repeated per receiving player.
- `as_slice<u16>` 6.7 %: `deref<u16>`, section block-state reads. Was 6.9 %; unchanged,
  repeated.
- `memcpy` 4.1 %: `load_machine_word_t_unaligned` 467, `load_u32_unaligned` 463,
  `store_u64_unaligned` 30 - libdeflate's match copy. New leaf, same compression work.
- `evaluate_condition_prepared` 2.6 %: the surface-rule program (`run_program`). Was
  `evaluate_rule` 2.3 %; renamed by the flat rule program, same work.
- `__libc_realloc` 2.6 %: `alloc::unix::realloc`. Writer and chunk buffers; was 2.4 %.
  Repeated.

50-bot exploration, tree B:
- `lz_extend` 9.7 %: from `hc_matchfinder_longest_match`, libdeflate. Same compression work
  as A; the leaf split differs because of LTO layout, not because more work is done.
- `get` 5.6 %: `get` 991, `block` 173, `{closure#1}` 110, `noise_biome` 11. Section/block
  reads; repeated.
- `hc_matchfinder_longest_match` 5.5 %: `deflate_compress_lazy_generic`. The same compression
  as A's first row, split differently.
- `as_ref<Section>>` 3.8 %: `inner<Section>`. Section access; was 2.3 %
  (`as_ref<ArcInner<Section>>`). Repeated.
- `__libc_realloc` 2.6 %: writer buffers; repeated.

### Already tried and dropped: do not repeat

- **Shared compressed frames** (`891ca166`, reverted in `71eecd32`): a 32 MiB content-hashed
  cache of compressed frames in the writers, so a chunk packet is compressed once for all
  receiving players. It measured 0.965 [0.953-0.976] CPU per tick in the exploration and
  0.981 [0.918-0.990] in mobs, with MSPT inside noise, but peak RSS rose 6.9 % (explore) and
  8.2 % (mobs) in every block. Dropped on memory. With libdeflate now 1.6x faster than the
  zlib it was tried on, the remaining CPU it could remove is smaller, not larger.
- **The three tracking commits** (`3b341312`, `6267a874`, `cf7fc5d6`): a sent-chunk bit mask
  for `ChunkTracker::is_sent`, one viewer lookup per burst, and an allocation-free viewer
  walk. Together they measured 0.995 CPU per tick in both workloads - inside the 1.9 %
  (mobs) and 0.6 % (explore) noise bands - with every other metric inside its band too.
  Dropped: a win equal to its band is not a win.
- **Chunk-packet encode cache (A6)**: the first tick profile put `encode_chunk` at 0.5 % of
  the exploration and 0.1 % of mobs; compression is 30-50 times more expensive per chunk.
  Dropped then; this profile still shows encode at 0.8-1.0 % of the exploration process and
  0.1 % of mobs.

Kept in the same period, for context: player facts without a world snapshot (`c225708f`,
3.6 % mobs CPU), entity obstacle boxes on demand (`aca49fa8`, `4f1c6f82`, 11.4 % mobs CPU and
8.1 % MSPT mean), libdeflate compression (`cad1a472`, `b7a9707b`, 2.6 % mobs and 3.0 %
exploration CPU per tick), and the queue change `93226ca0` (B here, kept later: 21.6 % mobs and 3.4 %
exploration CPU per tick in its confirmation A/B, with 0.4 % more peak RSS in mobs).

Out of scope for this profile, not proposed: tick threading, snapshots and SIMD.

## 2026-12-16 - Tick profile split: block-read chunk and section lookups by caller

The folded stacks of the 2026-12-16 tick and network profile (tree A, `mobs-2200`, both
blocks, `*.Server_thread.folded`; block 2 covers 94.5 % of its CPU, the rest 96.8-100.4 %)
split by caller, before any code change. Every count is the samples of one leaf summed over
the stacks that carry it, so a line counts once per sample. Shares are of the tick thread's
samples, 38,323 for the two blocks together (21,019 and 17,304). The entity index, chunk
ticking/random ticks, tracking and scans rows belong to the other workers on this batch and
are listed only to show the split.

### `eq<ChunkPos, ChunkPos>` (the chunk-position comparison), by caller

| Caller | Block 1 | Block 2 | Merged | Merged % | Scope |
|---|---:|---:|---:|---:|---|
| Block reads, `for_each_chunk_state` (collision gather 795, fluid scan 285 of the chunk-holder lookups) | 4 | 791 | 795 | 2.07 % | this task |
| `ChunkTracker::is_sent` (chunk set membership) | 28 | 609 | 637 | 1.66 % | other worker |
| Random ticks, `chunk_at` | 217 | 6 | 223 | 0.58 % | other worker |
| Entity index (`ChunkSlices`) | 201 | 0 | 201 | 0.52 % | other worker |
| Fluid, `touching_unloaded_chunk` | 57 | 4 | 61 | 0.16 % | this task |
| AI freezing | 0 | 35 | 35 | 0.09 % | - |
| Movement: climbable | 26 | 0 | 26 | 0.07 % | this task |
| Collision gather, `collect_colliders` | 24 | 0 | 24 | 0.06 % | this task |
| Movement: in wall | 0 | 22 | 22 | 0.06 % | this task |
| Movement: step effects | 8 | 9 | 17 | 0.04 % | this task |
| Movement: travel | 4 | 7 | 11 | 0.03 % | this task |
| Neighbour updates, `check_neighbour_blocks` | 3 | 0 | 3 | 0.01 % | this task |
| Movement: `state_if_loaded` | 0 | 2 | 2 | 0.01 % | this task |
| Chunk holder, other | 3 | 2 | 5 | 0.01 % | - |
| `is_loaded` | 1 | 0 | 1 | 0.00 % | this task |
| Total | 576 | 1,481 | 2,057 | 5.37 % | |

The two blocks split the leaf differently (LTO inlining moves it between `eq<ChunkPos>`,
`spec_eq` and the surrounding `get`), so the merged column is the one to read for ranking:
the block-read path is the largest in-scope caller either way, and in block 2 it is the
largest caller of all.

### The section read behind it

`locate` (`BitStorage::locate`, the per-block section read) is 984 samples (2.57 %): 644
under `find_supporting_block`, 99 under `travel`, 63 under the `physics::inside` walk, 36
under `check_neighbour_blocks`, 4 under `collect_colliders` and 138 elsewhere. The palette
`get` leaf under `block` is another 1,643 samples (4.29 %). Both are paid once per block,
while the section itself is selected once per X run (already done, `d019cb64`).

### What the split says

Inside one physics query the chunk is resolved once per (Y row, Z row, X run) and the
section once per X run: a standing mob's collision box spans about five Y rows, so the same
chunk and the same section are looked up again and again for one query. A query's chunk
depends only on X and Z, so a lookup cache spanning the rows of one `for_each_chunk_state`
call removes the repeats; the section depends only on the chunk and the Y row, so it can
be held across the Z rows and X runs of that row. Both are repeated work this table shows.

## 2026-12-16 - Tick A/B: block-read chunk and section caching (dropped)

Two candidates from the caller split above (`2b142843`), each measured alone against the
fixed base `ebdf778e` with the tick A/B kit of the 2026-12-16 profile method: `mobs-2200`
(canonical fixture, 120 s warm-up, 36 windows) and, for the second, the 50-bot exploration
(explore plan on that fixture's terrain, warm-up 0, 12 windows), three matched blocks on
separate fresh 6-vCPU VMs, the server on a 4-logical-CPU budget, baseline, duplicate
baseline and candidate in a per-block rotated order. Ratios are paired inside a block,
median [min-max]; the noise band is the largest `|duplicate / baseline - 1|`.

| Candidate | Workload | Metric | Candidate / baseline | Duplicate / baseline (A/A) | Noise band |
|---|---|---|---:|---:|---:|
| `d9cdb4ec`: an 8-entry chunk cache and a per-(chunk, Y row) section cache in `for_each_chunk_state` | mobs | CPU ms/tick | 1.003 [0.998-1.007] | 0.998 [0.993-1.015] | 1.5 % |
| | mobs | MSPT mean | 0.998 [0.998-1.007] | 0.999 [0.994-1.016] | 1.6 % |
| | mobs | MSPT p95 | 1.003 [0.993-1.015] | 0.997 [0.979-1.027] | 2.7 % |
| | mobs | MSPT p99 | 0.987 [0.986-1.015] | 0.987 [0.977-1.028] | 2.8 % |
| | mobs | KiB/s per bot | 1.001 [0.986-1.023] | 1.007 [0.989-1.023] | 2.3 % |
| | mobs | Peak RSS | 1.002 [1.001-1.006] | 1.000 [0.998-1.001] | 0.2 % |
| `e52546c7`: a block row read with one palette resolution and a stepped storage slot, plus the air table fetched once per shape walk | mobs | CPU ms/tick | 1.005 [0.984-1.039] | 1.015 [0.992-1.033] | 3.3 % |
| | mobs | MSPT mean | 1.003 [0.982-1.050] | 1.018 [0.993-1.035] | 3.5 % |
| | mobs | MSPT p95 | 1.007 [0.969-1.054] | 1.027 [1.001-1.053] | 5.3 % |
| | mobs | MSPT p99 | 1.024 [0.988-1.029] | 1.010 [0.983-1.031] | 3.1 % |
| | mobs | KiB/s per bot | 0.993 [0.983-1.007] | 1.002 [0.989-1.020] | 2.0 % |
| | mobs | Peak RSS | 1.001 [1.000-1.002] | 1.002 [0.996-1.003] | 0.4 % |
| | explore | CPU ms/tick | 0.998 [0.988-1.005] | 0.989 [0.986-1.002] | 1.4 % |
| | explore | MSPT mean | 0.996 [0.974-1.000] | 0.984 [0.979-1.003] | 2.1 % |
| | explore | MSPT p95 | 0.990 [0.935-1.020] | 0.987 [0.967-1.010] | 3.3 % |
| | explore | MSPT p99 | 0.997 [0.960-1.048] | 0.996 [0.981-1.004] | 1.9 % |
| | explore | KiB/s per bot | 1.001 [0.999-1.002] | 0.998 [0.997-0.998] | 0.3 % |
| | explore | Peak RSS | 0.999 [0.998-1.000] | 1.000 [0.999-1.002] | 0.2 % |

Both dropped. Neither candidate's CPU per tick is beyond the band in any workload it was
measured in, and no metric improves beyond its band. The first candidate's peak RSS is higher
than the baseline in all three blocks, with its median at the edge of the 0.2 % band. The chunk and section lookups the split ranks first are real,
but the repeats a query can remove are a small part of them: the first lookup per query stays,
and the A/B does not resolve the rest. The exploration was not run for the first candidate:
its block reads are 5.6 % of that tick thread against 26.5 % in `mobs-2200`, so it cannot
turn a below-band result into a win.

No change from this task is kept. The two candidates stay on `wip/perf/physics-chunk-cache`
and `wip/perf/physics-block-row`.

## 2026-12-16 - Tick A/B: tracking walks and packet batching

Code under test: `perf/tracking` from `integ/perf` at `e6990fd8`, release build, every setting
at its default. Machine: a 6-vCPU Linux cloud VM, the server pinned to a 4-logical-CPU budget
and the bench client to the remaining core.

Method: four variants per block on separate fresh VMs - the baseline, the baseline again
(A/A), the tracking half (three commits) and everything - rotated per block, three blocks.
Two workloads: `mobs-2200` (canonical fixture, 120 s warm-up, 36 windows) and the 50-bot
exploration (explore plan on that fixture's terrain, warm-up 0, 12 windows). Ratios are paired
inside a block and reported as median [min-max] over the three blocks; the noise band is the
largest `|duplicate / baseline - 1|`. The `all / track` ratio (the queue change alone) is the
ratio of the two variants' CPU per tick in the same block.

### The candidates

- Sent-chunk bit mask: `ChunkTracker::is_sent` (Paper's `isChunkSent`, the chunk condition of
  entity tracking, run for every entity x player pair of a tick) was an `FxHashSet<ChunkPos>`
  lookup, and the profile put `eq<ChunkPos>` at 2.6 % of the mobs window. The tracker now
  keeps a bit per chunk of the view window next to the set.
- One viewer lookup per burst: the change pass looked a viewer's `Player` up once per
  (viewer, packet) instead of once per burst.
- Allocation-free viewer walk: `EntityTracker::update_viewers` collected every player id and
  sorted it for every entity every tick; it walked the seen ids first and the others after,
  with the additions sorted so the pairing order stays the connection-id order.
- One queue item per flush: every packet was its own message on the connection's bounded
  flume queue (a send, atomics and often a futex wake of the writer per packet). The sink now
  buffers the messages of a flush and hands them over as one item (or every 512 messages
  inside a burst), and the writer walks them one by one with the same per-message rules, so
  packet order and flush boundaries are unchanged; encoding and compression start at the
  flush instead of during the tick. The bound stays 16,384 messages (unflushed plus queued;
  the writer subtracts a batch when it takes it), and a send after the writer is gone fails
  at once.

### Results

`all` is everything, `track` the three tracking commits, `dup` the baseline rerun.

| Workload | Metric | all / base | track / base | dup / base (A/A) | Noise band |
|---|---|---:|---:|---:|---:|
| mobs | CPU ms/tick | 0.837 [0.834-0.871] | 0.995 [0.942-1.008] | 1.010 [0.999-1.019] | 1.9 % |
| mobs | MSPT mean | 0.929 [0.912-0.952] | 0.996 [0.933-1.016] | 1.016 [0.997-1.023] | 2.3 % |
| mobs | MSPT p95 | 0.940 [0.909-0.953] | 1.012 [0.937-1.020] | 1.021 [1.013-1.022] | 2.2 % |
| mobs | MSPT p99 | 0.909 [0.907-0.914] | 0.999 [0.961-1.003] | 1.004 [0.993-1.004] | 0.7 % |
| mobs | KiB/s per bot | 0.997 [0.992-1.009] | 1.001 [0.986-1.008] | 1.000 [0.995-1.017] | 1.7 % |
| mobs | Peak RSS | 1.000 [1.000-1.004] | 1.000 [0.999-1.002] | 1.000 [0.998-1.001] | 0.2 % |
| explore | CPU ms/tick | 0.960 [0.956-0.973] | 0.995 [0.990-0.998] | 1.006 [0.997-1.006] | 0.6 % |
| explore | MSPT mean | 0.968 [0.960-0.991] | 0.993 [0.992-0.993] | 1.017 [0.990-1.019] | 1.9 % |
| explore | MSPT p95 | 0.966 [0.954-0.971] | 0.974 [0.969-0.975] | 0.996 [0.964-1.015] | 3.6 % |
| explore | MSPT p99 | 1.045 [1.024-1.047] | 1.003 [1.000-1.058] | 1.010 [1.004-1.039] | 3.9 % |
| explore | KiB/s per bot | 0.998 [0.996-1.001] | 0.998 [0.996-0.999] | 0.998 [0.993-0.999] | 0.7 % |
| explore | Peak RSS | 1.001 [1.000-1.003] | 0.999 [0.998-1.003] | 1.002 [0.999-1.002] | 0.2 % |

The queue change alone (`all / track`, CPU per tick): **0.864 [0.839-0.888]** in `mobs-2200`
and **0.969 [0.961-0.975]** in the exploration, both far beyond the 1.9 % / 0.6 % bands.

### Dropped: the three tracking commits (`3b341312`, `6267a874`, `cf7fc5d6`)

Their sum is 0.5 % CPU per tick in both workloads (0.995 median), which is not strictly
beyond the noise band in either (1.9 % in mobs, 0.6 % in explore), and no other metric beats
its band: MSPT mean 0.996 / 0.993, p95 1.012 / 0.974, p99 0.999 / 1.003, RSS flat. A win
equal to its band is not a win, so the branch carries only the queue change; the profile's
tracking shares were already smaller than they looked, and the per-pair test and the walk
were not where the tick time went once the queue was fixed.

### One queue item per flush (`93226ca0`): kept, under the 1 % memory limit

Against the first run's baseline, CPU per tick falls 16.3 % in `mobs-2200` (0.837) and 4.0 %
in the exploration (0.960); against the tracking half, the queue change alone is 13.6 % and
3.1 % (`all / track` 0.864 and 0.969). MSPT mean follows (0.929 and 0.968 against the
baseline). The workload is unchanged: same chunk counts (8,550 in mobs), KiB/s within its
band in both workloads, TPS 20, and peak RSS flat in that run. In the exploration MSPT p99 is
1.045 [1.024-1.047] there, against a 3.9 % band, while mean and p95 improve and the bytes sent
and chunks delivered do not change: about 12 ticks of 1,200 decide the tail, so that run
neither proves nor clears it.

After `integ/perf` (now carrying the obstacle-box work) was merged into the branch, the
change was measured again on fresh VMs: base `integ/perf` (`e9b5d7da`), duplicate the same
binary, candidate the merged branch (`ef38dab9`), rotated order, the 50-bot exploration in 6
blocks and `mobs-2200` in 3. The pass rule was fixed before the data:

- (a) CPU per tick beats its band in at least one workload, same direction in every block;
- (b) for explore p99 the change fails if the median cand/base is above 1 + band (the band is
  the largest `|dup/base - 1|` of the 6 blocks), or if the candidate is worse than both the
  baseline and the duplicate in 5 or more of the 6 blocks;
- (c) nothing else regresses beyond its band.

| Workload | Metric | cand / base | dup / base (A/A) | Noise band |
|---|---|---:|---:|---:|
| explore | CPU ms/tick | 0.966 [0.960-0.978] | 1.006 [0.992-1.023] | 2.3 % |
| explore | MSPT mean | 0.971 [0.960-0.990] | 1.009 [0.996-1.040] | 4.0 % |
| explore | MSPT p95 | 0.990 [0.962-1.009] | 1.008 [0.986-1.047] | 4.7 % |
| explore | MSPT p99 | 1.003 [0.942-1.047] | 1.009 [0.972-1.061] | 6.1 % |
| explore | KiB/s per bot | 1.001 [0.995-1.003] | 1.003 [0.999-1.004] | 0.4 % |
| explore | Peak RSS | 1.000 [0.997-1.004] | 1.001 [0.995-1.003] | 0.5 % |
| mobs | CPU ms/tick | 0.784 [0.783-0.816] | 0.998 [0.972-1.011] | 2.8 % |
| mobs | MSPT mean | 0.892 [0.888-0.929] | 1.002 [0.969-1.007] | 3.1 % |
| mobs | MSPT p95 | 0.884 [0.877-0.949] | 0.983 [0.957-1.029] | 4.3 % |
| mobs | MSPT p99 | 0.878 [0.871-0.953] | 0.984 [0.972-1.034] | 3.4 % |
| mobs | KiB/s per bot | 0.983 [0.981-1.018] | 0.992 [0.990-1.017] | 1.7 % |
| mobs | Peak RSS | 1.004 [1.002-1.007] | 0.999 [0.999-1.001] | 0.1 % |

Every block's absolute explore p99 (base / duplicate / candidate), blocks 1 to 6:
23.542 / 22.892 / 22.183, 21.933 / 22.117 / 22.033, 22.275 / 22.958 / 22.325,
20.875 / 22.142 / 21.850, 21.217 / 21.342 / 21.242, 20.283 / 20.483 / 20.383.
Every block's absolute mobs peak RSS in MiB (base / candidate / duplicate):
490.06 / 493.28 / 490.50, 490.68 / 491.43 / 490.26, 491.36 / 493.47 / 490.70.

(a) passes: CPU per tick is 0.966 [0.960-0.978] in the exploration against a 2.3 % band, the
candidate lower in all six blocks, and 0.784 [0.783-0.816] in `mobs-2200` against 2.8 %.
(b) passes: the exploration p99 median 1.003 is below 1 + 6.1 %, and no block has the
candidate worse than both the baseline and the duplicate.
(c) fails on one metric: peak RSS in `mobs-2200`, 1.004 [1.002-1.007] against a 0.1 % band
(about +2 MiB on 490 MiB), above the baseline in every block. The memory is most likely the
per-connection batch buffers - the queue now holds batches instead of single messages - but
that was not measured. Nothing else regresses beyond its band: explore RSS 1.000
[0.997-1.004] against 0.5 %, every MSPT cell within or better than its band, KiB/s within
0.4 % / 1.7 %, chunks, wall and TPS flat.

Verdict: kept. The change failed the rule as it stood, which allowed no regression beyond
noise, so it was held instead of merged. The rule was then changed by decision, after these
results: peak memory may rise by up to 1 % of the base, in total for a hand-off against the
previous one, when CPU improves clearly beyond its band. At 1.004 [1.002-1.007] in
`mobs-2200` and 1.000 in the exploration, for 21.6 % and 3.4 % less CPU per tick, the change
is inside that limit.

### Exactness

The queue change moves no byte: the writer receives the same message sequence, in the same
order, split into items only; every flush boundary is the same `Flush` message at the same
place. The workspace suite passed on the branch before `integ/perf` was merged into it (7,392
tests, 16 skipped), and so did the Docker differentials that cover packets: 25 tests over `differential_commands`,
`differential_dimensions`, `differential_entities` and `differential_fire`, and 40 over
`differential_mobs`, `differential_mounts`, `differential_multiplayer`,
`differential_online`, `differential_pets`, `differential_projectiles` and
`differential_proxy`. The sink tests cover the message bound (one batch, across batches, a
40,000-message burst with and without a draining writer, the 511/512/513 boundaries, close at
the bound, writer gone, count back to zero) and the writer test
`a_client_that_stops_reading_is_bounded_then_released` runs the real write loop against a
pipe nobody reads and checks the held messages stay within the 16,384-message bound plus one
batch and the blocked buffer, that the sink fails at the bound, and that everything drains
afterwards. No golden changed.

## 2026-12-16 - Running total after the tick batches: CPU and peak memory against `52e24f07`

Memory may rise by up to 1 % per hand-off when CPU clearly improves, so the total is measured
directly instead of by multiplying the single results. Base `52e24f07`, candidate `cc7e8e7f`
(density interpolation, the third section pass, obstacle boxes on demand and one queue item per
flush), the same base binary rerun as duplicate; 3 blocks per scenario on fresh VMs, without
Paper. Median [min-max] of the ratios inside each block; the band is the largest
`|duplicate / base - 1|`.

| Scenario | CPU / base | CPU band | Peak RSS / base | RSS band |
|---|---:|---:|---:|---:|
| view r32, 1 worker | 0.935 [0.932-0.941] | 0.5 % | 0.999 [0.998-1.000] | 0.6 % |
| view r32, 4 workers | 0.934 [0.932-0.935] | 0.3 % | 0.999 [0.997-1.001] | 0.1 % |
| bulk r32, 1 worker | 0.950 [0.946-0.955] | 0.5 % | 0.999 [0.998-1.003] | 0.1 % |
| bulk r32, 4 workers | 0.941 [0.936-0.951] | 0.7 % | 0.999 [0.998-1.002] | 1.2 % |
| `mobs-2200` | 0.796 [0.794-0.809] | 2.1 % | 1.001 [1.000-1.003] | 0.1 % |
| 50-bot exploration | 0.921 [0.919-0.929] | 1.2 % | 1.002 [1.001-1.014] | 0.3 % |

CPU is per chunk in the first four rows and per tick in the last two, and beats its band in
every block of every scenario. Tick time:

| Workload | MSPT mean | Band | MSPT p95 | Band | MSPT p99 | Band |
|---|---:|---:|---:|---:|---:|---:|
| `mobs-2200` | 0.900 [0.898-0.918] | 2.0 % | 0.910 [0.908-0.922] | 4.9 % | 0.911 [0.887-0.914] | 3.0 % |
| 50-bot exploration | 0.954 [0.938-0.958] | 0.7 % | 0.967 [0.952-0.990] | 4.6 % | 0.995 [0.966-1.025] | 2.0 % |

The exploration's p95 and p99 are inside their bands, so no gain is claimed there. Chunks
delivered and TPS are unchanged.

Peak memory is at most 1.002 of the base in the median. The exploration's third block is the
exception at 1.014 (583.2 MiB against 575.3); the other two are 1.001 and 1.002, and three
blocks cannot say whether that one is chance. The 1.006 seen in the view at 1 worker after the
third chunk batch did not repeat here.

## 2026-12-16 - Tick thread by caller: chunk ticking and player/entity scans

The starting table for the chunk-ticking and scan work: the tick thread's folded stacks split
by caller. Source: the `Server_thread` stacks of tree A of the 2026-12-16 tick and network
profile above (the 50-bot exploration), both blocks merged: 9,204 samples, 5,085 in block 1
and 4,119 in block 2. A row counts the samples whose stack contains the frame (inclusive), so
a row contains the rows nested under it; shares are of the merged tick thread unless the row
says otherwise. 75.3 % of the tick thread is the level tick (`tick_level`); the rest is packet
handling and the manager work around it.

The phases the level tick calls (direct callee of `tick_level`):

| Phase | Samples | Share |
|---|---:|---:|
| `tick_random` (random ticks) | 1,810 | 19.7 % |
| `tick_players_living` (living tick of every player) | 1,582 | 17.2 % |
| `ChunkManager::tick` (unloads, loads, generation, light) | 896 | 9.7 % |
| `tick_scheduled` (block and fluid ticks) | 511 | 5.6 % |
| `players_server_travel` | 363 | 3.9 % |
| `tick_entity_phase` | 361 | 3.9 % |
| `tick_entity_trackers` | 361 | 3.9 % |
| `light::pass` | 279 | 3.0 % |
| `update_ticking_levels` | 213 | 2.3 % |
| `send_chunks` | 177 | 1.9 % |
| `tick_block_entities` | 128 | 1.4 % |
| `tick_advancements` | 82 | 0.9 % |

The repeated groups, with their caller chain (innermost frame first) and the share in each
block:

| Group | Caller chain | Block 1 | Block 2 | Merged |
|---|---|---:|---:|---:|
| Random-tick section list read | `as_slice<u16>` <- `deref<u16>` <- `Section::random_ticks` <- `ticking_list` <- `tick_section` <- `tick_chunk_with` <- `tick_chunk` <- `level::random_ticks` <- `tick_random` <- `tick_level` | 17.9 % | 16.6 % | 17.3 % |
| Random ticks, whole phase | `tick_random` | 20.1 % | 19.2 % | 19.7 % |
| The block ticks the draws hit | `random_tick` (behaviour) <- `tick_section` | 1.0 % | 1.3 % | 1.1 % |
| Precipitation trigger | `tick_column` <- `tick_chunk_with` | 0.4 % | 0.4 % | 0.4 % |
| Damage sources of a player living tick | `damage_sources` <- `with_player_living` <- `tick_player_living` <- `tick_players_living` | 9.8 % | 11.2 % | 10.4 % |
| A source's display name | `display_name` <- `source_of` <- closure <- `damage_sources` | 6.7 % | 7.3 % | 7.0 % |
| The entity-type identifier in it | `player_type` <- `display_name` | 2.7 % | 2.4 % | 2.6 % |
| Locator-bar waypoint work | any `waypoint` frame (`update_waypoint`, `update_player`, `waypoint_views`, `send_waypoints`) | 6.2 % | 4.7 % | 5.5 % |
| Player snapshot for the block world | `player_snapshot` <- `level_inputs` / `player_facts` | 13.9 % | 14.9 % | 14.3 % |
| Block world inputs | `level_blocks` | 12.6 % | 14.2 % | 13.3 % |
| Living context of one player | `with_player_living` | 21.3 % | 22.3 % | 21.8 % |
| Scheduled block and fluid ticks | `tick_scheduled` | 4.5 % | 6.9 % | 5.6 % |
| Ticking-level update | `update_ticking_levels` | 2.5 % | 2.1 % | 2.3 % |

What the table says:

- Random ticks are 19.7 % of the tick thread, and 17.3 points of that is one read: the
  conversion of a section's `Vec<u16>` random-tick list to a slice, for every section of every
  entity-ticking chunk, every tick. The ticks the draws actually hit are 1.1 %. The list is
  empty in most sections, but every section is still visited and its list read.
- The scans are the second group: `with_player_living` is 21.8 %, and each of the 50 players'
  living ticks rebuilds the damage-source list of all 50 players, display names included
  (10.4 %, 7.0 % of it text, 2.6 % the parsed `minecraft:player` identifier). The locator bar
  rebuilds its view map and rescans its link map per move packet (5.5 %).
- `player_snapshot` (14.3 %) is rebuilt for every `level_blocks` call; it belongs to the
  block-world input work, not to this task.

### What was tried

Both changes measured against `ebdf778e` (`integ/perf`) with the tick A/B method of
`perf-tracking`: one isolated 6-vCPU cloud VM per block, base and a duplicate of base plus
the candidate, rotated order, three blocks; `mobs-2200` and the 50-bot exploration. Ratios
are candidate/base, below 1 is better; the noise band is the largest paired duplicate-base
deviation of the metric.

- `e9280d4d` **Random-tick section scan, dropped (reverted).** The random-tick pass skipped
  empty sections under one chunk borrow instead of re-reading the chunk for each section.
  The 50-bot exploration: CPU per tick 0.991 [0.988-0.992] against a 1.1 % noise band - not
  strictly beyond it, so dropped. (MSPT mean was 0.954 [0.954-0.965] against a 2.2 % band,
  but CPU per tick is the criterion.) `mobs-2200`: CPU per tick 1.005 [1.004-1.017] inside
  its 4.3 % band.
- `7339423c` **Damage sources once per tick: dropped (stale).** Each player's living
  context rebuilt the source list of all players (display names, parsed entity type); the
  living tick built it once and refreshed the entry of the player it ticked. But one
  player's tick can change another (a kinetic charge, an entity event, a command block that
  moves, clears, hurts or kills): the next context read the old entry. The 50-bot
  exploration measured CPU per tick 0.958 [0.945-0.965] against a 1.4 % band, MSPT mean
  0.868 [0.846-0.872], p95 0.918 [0.871-0.939], p99 0.943 [0.925-0.947], KiB/s per bot
  0.998 [0.993-1.006] and peak RSS 0.999 [0.995-1.000]; `mobs-2200` CPU per tick 0.979
  [0.964-1.018] against a 2.8 % band. The numbers were good, the design was not.
- `1d7e1fc4` **Damage sources on demand: kept.** Each living context answers a player source
  when the pipeline asks for it: its own player from a snapshot taken before the body, every
  other player from the player map at the call (the world view does not hold the map, so no
  player changes behind it). The 50-bot exploration: CPU per tick 0.925 [0.923-0.927]
  against a 2.3 % band, MSPT mean 0.858 [0.857-0.871], p95 0.898 [0.893-0.902], p99 0.936
  [0.918-0.943], KiB/s per bot 0.999 [0.993-1.003], peak RSS 1.000 [0.999-1.002].
  `mobs-2200`: CPU per tick 0.981 [0.979-0.992] against a 1.2 % band, MSPT mean 0.988
  [0.985-0.990]. Measured at `acecb507`, a test-only import move on top.

No change from this task is kept. The split commit (`2b142843`) is the branch's only commit.

## 2026-12-16 - Tick profile split: mob AI and pathfinding by caller

The folded stacks of the 2026-12-16 tick and network profile (tree A, `mobs-2200`, both
blocks, `*.Server_thread.folded`; block 1 covers 96.8 % of its CPU and block 2 94.5 %), split
by caller before any code change. Every count is the samples of one row summed over the stacks
that carry it, so a line counts once per sample. Shares are of the tick thread's 38,323
samples (21,019 and 17,304). The rows of one table overlap unless the text says otherwise.

The AI subtree is every sample whose stack goes through a mob's `ai_step` under
`tick_entity`: 17,535 samples, 45.8 % of the tick thread. It is much larger than the
"entity AI/pathing" stage row of the profile (18.7 % of the tick thread) because the stage
partition counts a sample once, for the innermost matching frame: a goal that moves the mob is
counted under physics/collision, a goal that queries nearby entities under scans or tracking.
The other workers' rows (player snapshot, chunk ticking and random ticks, player scans, entity
index) are left alone here.

### The AI subtree by the work it enters

Each sample counts once, for the first Plank owner inside `ai_step` (the direct child of
`ai_step` in the call chain).

| Work | Block 1 | Block 2 | Merged | % of tick |
|---|---:|---:|---:|---:|
| Movement, `travel_mob` | 3,645 | 3,573 | 7,218 | 18.83 % |
| Goal selector, `tick_selectors` | 2,067 | 1,969 | 4,036 | 10.53 % |
| Block effects, `apply_recorded_effects` | 799 | 784 | 1,583 | 4.13 % |
| Entity pushing, `push_entities` | 741 | 692 | 1,433 | 3.74 % |
| Brain/custom step, `custom_server_ai_step` | 680 | 527 | 1,207 | 3.15 % |
| Pre-step bookkeeping, `pre_ai_step` | 166 | 127 | 293 | 0.76 % |
| Freezing, drowning, sunburn, water | 232 | 196 | 428 | 1.12 % |
| Other | 715 | 622 | 1,337 | 3.49 % |

Inside `server_ai_step` (6,439 samples) the direct children are the goal selector
(`tick_selectors` 4,046, 62.8 %), the brain and species custom step (`custom_server_ai_step`
1,215, 18.9 %), the navigation tick (690, 10.7 %), the `split` of the AI record (372, 5.8 %,
whose leaf is a `Box<Brain>` deref and is read as an inlining artifact) and the move control
(70).

### The goal selector

Every sample under `tick_selectors` (4,036) once more, overlapping items:

| Item | Samples | % of selector |
|---|---:|---:|
| Path search (`find_path`) | 2,087 | 51.7 % |
| Carries `LivingFacts` (built from players by goals) | 522 | 12.9 % |
| Carries the entity store's `Slot` lookup | 248 | 6.1 % |
| `can_take_locks` (selector bookkeeping) | 176 | 4.4 % |
| Allocation and free leaves | 210 | 5.2 % |

The path search is half the goal selector and nearly all of the AI's path work (2,087 of the
2,092 path samples in the whole AI subtree).

### The path search, `find_path` (2,092 samples)

| Frame | Samples | % of path |
|---|---:|---:|
| `find_path_in` / `search` | 2,035 | 97.3 % |
| `walk_neighbors` | 1,851 | 88.4 % |
| `find_accepted_node` | 1,682 | 80.4 % |
| `cached_type` | 966 | 46.2 % |
| `box_type` | 866 | 41.4 % |
| `static_path_type` | 807 | 38.6 % |
| `cell_type` | 780 | 37.3 % |
| `get_or_compute` (the raw type cache) | 711 | 34.0 % |
| `check_neighbour_blocks` | 692 | 33.1 % |
| `floor_level_of` | 419 | 20.0 % |
| `try_jump_on` | 291 | 13.9 % |
| `has_collisions` | 209 | 10.0 % |
| `first_ground_below` | 192 | 9.2 % |
| `update_cost_to_max` | 86 | 4.1 % |

### What is repeated

- **Cell types are evaluated again for every box that covers them.** `box_type` walks the
  mob's box cell by cell through `cell_type`, and `cell_type` is not memoised: only the raw
  block type behind it is (`PathTypeCache`), and only the whole box result is (`cached_type`,
  per node position). The box grows upward from the node, so the cell above one node is the
  cell below the next, and its `static_path_type` - including the 24-cell
  `check_neighbour_blocks` scan when it is open over solid ground - runs once per covering
  box. `check_neighbour_blocks` (692) and the raw lookups under it are the cost.
- **The origin cell is evaluated twice in one `box_type`.** The corner loop already visits
  `(0, 0, 0)`, and the function reads `cell(x, y, z)` again afterwards for the big-mob and
  open-cell adjustments.
- **`cached_type` hashes its position twice on a miss**: `get` to check, then `insert`.
- **The brain's memory expiry walks every slot every brain tick.** `forget_outdated` iterates
  all 115 `Option<Slot>`s (364 samples) although only slots with a finite time to live can
  change; the rest are `NEVER_EXPIRE`.
- **Goals rebuild `LivingFacts` from all players, per goal, per tick.** 638 AI samples carry
  `LivingFacts` and one stack carries three nested `from_iter<LivingFacts>` (392 samples).
- **Tag and registry lookups by name are already cached**: `static_tag` (692 AI samples) is an
  address-keyed slot cache over `registry_tag`'s map, and `attribute_id` (191) has an
  address hint per name. What is left in those rows is the cache check (a TLS access and a
  four-word key comparison, 378 samples under `static_tag`) and `Tag::contains`'s linear scan,
  not a repeated name search.
- **Each search collects its target list into a fresh `Vec`** (`grow_one<BlockPos>`, 76
  samples).

### What the split says

The repeated work worth removing is in the walk evaluator's cell evaluation (the same cell
typed again for overlapping boxes, the origin twice), in the brain's expiry scan and in the
selector's per-goal fact lists. The block-read path under movement is the largest AI cost but
its chunk and section caching was already measured and dropped, and the tag and attribute
lookups are already cached; neither is repeated here.

## 2026-12-16 - Tick A/B: AI cell memo and brain expiry (both dropped)

The two candidates from the AI split above, measured against the fixed base `aae58686`: the
cell memo alone, then the brain expiry **on top of the cell memo** (its commit follows the
memo's, so its rows are both changes together, not the brain change alone), with the tick A/B kit of the 2026-12-16 profile method: `mobs-2200` (canonical
fixture, 120 s warm-up, 36 windows) and the 50-bot exploration (explore plan on that fixture's
terrain, warm-up 0, 12 windows), three matched blocks on separate fresh 6-vCPU VMs, the server
on a 4-logical-CPU budget, baseline, duplicate baseline (the same base binary rerun) and
candidate in a per-block rotated order. Ratios are paired inside a block, median [min-max] over
the three blocks; the noise band is the largest `|duplicate / baseline - 1|`.

| Candidate | Workload | Metric | Candidate / baseline | Duplicate / baseline (A/A) | Noise band |
|---|---|---|---:|---:|---:|
| `84e98417`: cell-type memo in the walk evaluator | mobs | CPU ms/tick | 0.999 [0.999-1.017] | 1.003 [1.002-1.004] | 0.4 % |
| | mobs | MSPT mean | 0.999 [0.998-1.020] | 1.006 [1.002-1.006] | 0.6 % |
| | mobs | MSPT p95 | 1.005 [0.997-1.039] | 1.008 [1.000-1.025] | 2.5 % |
| | mobs | MSPT p99 | 1.017 [0.986-1.027] | 0.997 [0.993-1.040] | 4.0 % |
| | mobs | KiB/s per bot | 0.997 [0.994-1.002] | 0.987 [0.985-0.998] | 1.5 % |
| | mobs | Peak RSS | 0.999 [0.999-1.000] | 1.001 [1.000-1.002] | 0.2 % |
| | explore | CPU ms/tick | 0.998 [0.997-1.012] | 1.006 [0.988-1.007] | 1.2 % |
| | explore | MSPT mean | 1.008 [1.007-1.020] | 1.007 [0.989-1.008] | 1.1 % |
| | explore | MSPT p95 | 1.014 [1.013-1.033] | 1.014 [0.993-1.017] | 1.7 % |
| | explore | MSPT p99 | 0.982 [0.963-1.043] | 0.977 [0.963-1.022] | 3.7 % |
| | explore | KiB/s per bot | 0.998 [0.996-1.007] | 0.999 [0.993-1.002] | 0.7 % |
| | explore | Peak RSS | 0.999 [0.997-1.002] | 1.000 [1.000-1.001] | 0.1 % |
| `f787ff65`: tick only expiring brain memories, with the cell memo | mobs | CPU ms/tick | 0.997 [0.993-0.997] | 1.006 [0.988-1.012] | 1.2 % |
| | mobs | MSPT mean | 0.995 [0.991-0.998] | 1.004 [0.988-1.014] | 1.4 % |
| | mobs | MSPT p95 | 1.001 [0.983-1.004] | 1.010 [1.008-1.037] | 3.7 % |
| | mobs | MSPT p99 | 0.984 [0.984-0.998] | 1.010 [0.996-1.060] | 6.0 % |
| | mobs | KiB/s per bot | 1.003 [0.989-1.003] | 1.002 [0.989-1.004] | 1.1 % |
| | mobs | Peak RSS | 1.001 [0.998-1.008] | 1.000 [0.997-1.002] | 0.3 % |
| | explore | CPU ms/tick | 1.007 [1.003-1.011] | 1.003 [0.987-1.008] | 1.3 % |
| | explore | MSPT mean | 1.007 [1.004-1.010] | 1.004 [0.976-1.011] | 2.4 % |
| | explore | MSPT p95 | 1.001 [0.995-1.007] | 0.991 [0.955-1.014] | 4.5 % |
| | explore | MSPT p99 | 1.034 [1.008-1.060] | 0.987 [0.958-1.051] | 5.1 % |
| | explore | KiB/s per bot | 0.999 [0.999-1.000] | 0.999 [0.997-1.000] | 0.3 % |
| | explore | Peak RSS | 0.998 [0.998-0.998] | 0.999 [0.998-1.002] | 0.2 % |

Both dropped. Neither candidate's CPU per tick is beyond its band in either workload: the cell
memo reads 0.999 in `mobs-2200` (band 0.4 %) and 0.998 in the exploration (band 1.2 %), with
its direction differing between the mobs blocks; the memo and the brain expiry together read
0.997 in `mobs-2200` (band 1.2 %) and 1.007, the wrong way, in the exploration (band 1.3 %).
The brain expiry was not measured alone; with the memo near 1.000 and the pair inside the
band, nothing points to a win there, and a change without a proven win is dropped. MSPT moves with the
band in both (the server holds 20 TPS and the tick is paced), and no other metric is out
beyond its band in the same direction in every block.

Peak RSS of the brain candidate in `mobs-2200` has one block beyond the band: block 2 is
489.47 -> 493.21 MiB (+3.74 MiB, +0.8 %) against 490.23 for the duplicate of the same base
binary; blocks 1 and 3 are 493.24 -> 492.24 and 491.05 -> 491.64 MiB. The change stores a
16-byte bit set per brain (about 16 KiB for a thousand brains), so the 3.7 MiB is run
variation, not the change; it is reported because it is beyond the band.

Exactness, checked before the A/B and with no golden regenerated:
- Cell memo (`84e98417`): the memo lives in the path context of one search and is cleared by
  the evaluator's `prepare`, so no answer crosses a search; inside one search the level is
  read-only (the same assumption the existing node and collision memos make). The 269 walk
  path cases, the amphibious, fly and swim goldens (path, open heap in array order, closed
  set, node costs) and the 50 path tests pass, plus a new randomized test: 4,000 random cells
  in a random terrain, both evaluators, at the world bottom and top, a chunk border and an
  unloaded chunk, each compared against the direct cell type with the memo emptied first.
- Brain expiry (`f787ff65`): a bit set of the slots with a finite time to live replaces the
  full scan; each slot's countdown is independent, so the visit order is not observable. A
  new randomized 5,000-step test drives set, set-with-expiry, erase, clear and the expiry tick
  over eight memories and compares every observable (value, time to live) against a model
  that ticks every slot; the brain suite passes.

No change from this task is kept: the revert is `8b9e8ea9`, and the branch's commits are the
split table (`841d6b21`) and the two measured-then-reverted candidates.

## 2026-12-16 - Tick profile split: player facts by caller

The folded stacks of the 2026-12-16 tick and network profile (tree A, both workloads, both
blocks, `*.Server_thread.folded`; `mobs-2200` block 2 covers 94.5 % of its CPU, the other
cells 96.8-100.4 %) split by caller, before any code change. `player_snapshot`
(`crates/plank-app/src/game/block_world.rs`) builds one `PlayerFacts` per player in the level;
every count below is its inclusive samples, so a stack counts once however deep the build
sits. Shares are of the tick thread's samples: 9,204 for the two 50-bot exploration blocks
(5,085 and 4,119), 38,323 for the two `mobs-2200` blocks (21,019 and 17,304). LTO moves a
leaf between neighbouring names from block to block, so the per-block columns are shown but
the merged share is the one to rank by.

### Callers of `player_snapshot`

50-bot exploration (`a-explore`):

| Enclosing phase | Entry point | Block 1 | Block 2 | Merged | Merged % |
|---|---|---:|---:|---:|---:|
| `with_player_living` (living tick, fall damage, omen updates) | `level_blocks` | 288 | 202 | 490 | 5.32 % |
| `move_exhaustion` (per accepted move) | `player_facts` | 167 | 107 | 274 | 2.98 % |
| `players_server_travel` (mob push) | `level_blocks` | 60 | 99 | 159 | 1.73 % |
| `move_exhaustion` | `level_blocks` | 38 | 89 | 127 | 1.38 % |
| `tick_players_living` | `level_blocks` | 63 | 54 | 117 | 1.27 % |
| `tick_block_entities` | `level_blocks` | 61 | 0 | 61 | 0.66 % |
| `check_fall_damage` (per accepted move) | `player_facts` | 10 | 32 | 42 | 0.46 % |
| `flush_player_game_events` | `level_blocks` | 6 | 4 | 10 | 0.11 % |
| `entity_phase` | other | 4 | 5 | 9 | 0.10 % |
| `post_process_chunk` | `level_blocks` | 4 | 3 | 7 | 0.08 % |
| `tick_players_living` | `player_facts` | 2 | 4 | 6 | 0.07 % |
| other (generation spawn, travel facts) | | 3 | 3 | 6 | 0.07 % |
| Total | | 706 | 613 | 1,319 | 14.33 % |

`mobs-2200` (`a-mobs`):

| Enclosing phase | Entry point | Block 1 | Block 2 | Merged | Merged % |
|---|---|---:|---:|---:|---:|
| `with_player_living` | `level_blocks` | 82 | 99 | 181 | 0.47 % |
| `tick_players_living` | `level_blocks` | 88 | 63 | 151 | 0.39 % |
| `move_exhaustion` | `player_facts` | 81 | 60 | 141 | 0.37 % |
| `players_server_travel` | `level_blocks` | 40 | 44 | 84 | 0.22 % |
| `check_fall_damage` | `player_facts` | 29 | 32 | 61 | 0.16 % |
| `move_exhaustion` | `level_blocks` | 23 | 25 | 48 | 0.13 % |
| `tick_players_living` | `player_facts` | 1 | 5 | 6 | 0.02 % |
| `tick_block_events`, `tick_block_entities`, `flush_player_game_events` | `level_blocks` | 7 | 3 | 10 | 0.03 % |
| other (entity phase, travel facts) | | 3 | 5 | 8 | 0.02 % |
| Total | | 358 | 336 | 694 | 1.81 % |

### Inside one build

Samples whose innermost matching frame is the part (merged over the blocks; "equipment"
includes the drop of the `[ItemStack; 8]` its client views return):

| Part | Explore samples | Explore % | Mobs samples | Mobs % |
|---|---:|---:|---:|---:|
| Equipment stacks (`current_equipment`, 8 client views) and their drop | 384 | 4.17 % | 212 | 0.55 % |
| Effect id by name (`effect_id`, 3 per player: invisibility, bad omen, trial omen) | 215 | 2.34 % | 119 | 0.31 % |
| Vec growth (`collect` with no size hint) | 203 | 2.21 % | 110 | 0.29 % |
| Pose flags (`is_crouching`, `is_sprinting`) | 120 | 1.30 % | 1 | 0.00 % |
| Players-map lookup (`players.get(&connection)`) | 66 | 0.72 % | 33 | 0.09 % |
| Vec write of the facts | 48 | 0.52 % | 26 | 0.07 % |
| Connection sort (`sort_unstable` of the keys) | 34 | 0.37 % | 21 | 0.05 % |
| Rest (per-player closure, self time, extend) | 249 | 2.71 % | 172 | 0.45 % |

### What the split says

One build is O(players), and the tick calls it O(players) times. Per player per tick the
per-player paths alone build it at least six times: the living tick's `with_player_living`,
the travel's mob push, and for one accepted move the exhaustion's `player_facts` and
`level_blocks` and the fall damage's `player_facts` and `with_player_living`. On top of that
come the level phases (scheduled ticks, random ticks, block events, block entities), the
entity phase, post-processing and creature spawn per chunk, one `player_facts` for the
living batch and one for the travels. For 50 players that is roughly 15,000 facts per tick
where 50 would describe the level once.

Not every caller reads what it builds. `with_player_living` builds a whole `level_blocks`
and then replaces its player list with the facts its caller already built
(`.with_players(facts.to_vec())`, `crates/plank-app/src/game/player/living.rs`): that build
is never read (490 samples, 5.32 % of the exploration tick). `move_exhaustion` and
`check_fall_damage` build `player_facts()` and then a second list inside `level_blocks()` /
`with_player_living`, and the second one is read by the fluid scan while the first is read
for the player's own eyes (401 and 42 samples). The level phases do read the facts (fire
spread, growth rules), so they need a list; the per-player paths mostly need one list per
tick, not one per player.

So the repeated work is both the number of builds and the cost of one: the equipment stacks
(4.17 %), the by-name effect id scans (2.34 %), the unsized `collect` (2.21 %), the pose
flags (1.30 %) and the key sort (0.37 %) are inside the build every time.
## 2026-12-16 - Tick A/B: player facts build

Two candidates from the caller split above (`3d415d22`), each measured alone against the
fixed base `aae58686` with the tick A/B kit of the 2026-12-16 profile method: `mobs-2200`
(canonical fixture, 120 s warm-up, 36 windows) and the 50-bot exploration (explore plan on
that fixture's terrain, warm-up 0, 12 windows), three matched blocks on separate fresh
6-vCPU VMs, the server on a 4-logical-CPU budget and the bench client on its own core,
baseline, duplicate baseline and candidate in a per-block rotated order. Ratios are paired
inside a block, median [min-max] over the blocks; the noise band is the largest
`|duplicate / baseline - 1|`.

### `a6921455`: level views take the caller's player facts (dropped)

`with_player_living` built a whole `level_blocks` and then replaced its player list with
the facts its caller already built; `move_exhaustion` built `player_facts()` and a second
list inside `level_blocks`.

| Workload | Metric | Candidate / baseline | Duplicate / baseline (A/A) | Noise band |
|---|---|---:|---:|---:|
| explore | CPU ms/tick | 0.974 [0.971-0.981] | 0.996 [0.981-1.002] | 1.9 % |
| explore | MSPT mean | 0.968 [0.959-0.972] | 1.001 [0.975-1.011] | 2.5 % |
| explore | MSPT p95 | 0.993 [0.984-0.995] | 1.004 [1.001-1.015] | 1.5 % |
| explore | MSPT p99 | 1.012 [0.953-1.032] | 0.993 [0.975-1.014] | 2.5 % |
| explore | KiB/s per bot | 0.997 [0.995-1.000] | 1.001 [0.994-1.002] | 0.6 % |
| explore | Peak RSS | 1.001 [0.998-1.003] | 1.001 [0.999-1.002] | 0.2 % |
| mobs | CPU ms/tick | 1.022 [1.002-1.040] | 1.004 [1.001-1.015] | 1.5 % |
| mobs | MSPT mean | 1.025 [0.999-1.049] | 0.999 [0.994-1.012] | 1.2 % |
| mobs | MSPT p95 | 1.029 [1.026-1.035] | 1.006 [0.991-1.006] | 0.9 % |
| mobs | MSPT p99 | 1.046 [1.015-1.054] | 1.019 [0.997-1.025] | 2.5 % |
| mobs | KiB/s per bot | 1.018 [1.002-1.021] | 1.024 [1.021-1.033] | 3.3 % |
| mobs | Peak RSS | 1.001 [1.000-1.004] | 1.001 [0.999-1.002] | 0.2 % |

Dropped. In the exploration CPU per tick is 2.6 % below baseline (band 1.9 %), in the same
direction in every block, and MSPT mean follows. In `mobs-2200` CPU per tick is 2.2 % above
baseline (band 1.5 %), all three blocks at or above 1, so the keep rule's "nothing regresses
beyond its band" fails. The removed work is real (a snapshot built and then replaced), but
the mobs regression is beyond noise and the change cannot be kept on this measurement.
Peak RSS: 577.0 / 577.8 / 577.6 MiB (explore block 1 base / cand / dup), 576.0 / 577.8 /
577.2 (block 2), 578.6 / 577.2 / 578.2 (block 3); 490.8 / 492.9 / 491.3 MiB (mobs block 1),
491.8 / 492.1 / 492.7 (block 2), 491.1 / 490.9 / 490.5 (block 3).

### `4478af01`: one facts build made cheap (kept)

The build resolved three effect ids by name for every player, built the eight equipment
stacks per player to read six item ids, and grew its list from four entries. It now resolves
the ids once per build, reads the equipment items from the slots, and allocates the list
once. The old build stays as the test oracle
(`player_snapshot_matches_the_stack_building_path`).

| Workload | Metric | Candidate / baseline | Duplicate / baseline (A/A) | Noise band |
|---|---|---:|---:|---:|
| explore | CPU ms/tick | 0.965 [0.945-0.986] | 0.993 [0.989-1.015] | 1.5 % |
| explore | MSPT mean | 0.953 [0.916-0.960] | 0.993 [0.993-1.029] | 2.9 % |
| explore | MSPT p95 | 0.945 [0.937-0.963] | 1.002 [0.994-1.006] | 0.6 % |
| explore | MSPT p99 | 0.970 [0.940-0.989] | 1.012 [0.973-1.032] | 3.2 % |
| explore | KiB/s per bot | 0.998 [0.998-1.000] | 0.999 [0.999-1.002] | 0.2 % |
| explore | Peak RSS | 0.999 [0.998-0.999] | 0.999 [0.996-1.003] | 0.4 % |
| mobs | CPU ms/tick | 0.990 [0.933-1.007] | 0.999 [0.958-1.035] | 4.2 % |
| mobs | MSPT mean | 0.992 [0.925-1.012] | 0.994 [0.950-1.041] | 5.0 % |
| mobs | MSPT p95 | 1.001 [0.943-1.012] | 0.996 [0.970-1.062] | 6.2 % |
| mobs | MSPT p99 | 0.970 [0.958-1.032] | 0.997 [0.993-1.079] | 7.9 % |
| mobs | KiB/s per bot | 1.005 [1.004-1.010] | 1.011 [1.003-1.016] | 1.6 % |
| mobs | Peak RSS | 0.997 [0.994-1.002] | 0.999 [0.998-1.002] | 0.2 % |

Kept. In the exploration CPU per tick falls 3.5 % (band 1.5 %), in every block below 1, with
MSPT mean down 4.7 % and p95 down 5.5 %; p99 (0.970) stays inside its 3.2 % band and KiB/s
and peak RSS are unchanged beyond noise. In `mobs-2200` every metric is inside its noise
band (the duplicate itself spread 4.2 % on CPU there), so nothing regresses beyond noise.
Peak RSS: explore 577.79 / 576.97 / 577.41 MiB (block 1 base / cand / dup), 576.36 /
575.73 / 578.32 (block 2), 578.46 / 577.57 / 576.29 (block 3); mobs 490.89 / 491.80 /
491.75 MiB (block 1), 492.21 / 490.73 / 491.73 (block 2), 492.57 / 489.64 / 491.55 (block 3).

The exploration is the workload the split ranks: player facts are 14.3 % of its tick thread
against 1.8 % in `mobs-2200`, so the same relative win inside the build moves far less of
the mobs tick. Nothing else was changed: tick threading, snapshots, SIMD and the other
workers' rows stay as they are.

## 2026-12-17 - Section biome containers, 26.3 (64 cells) against 26.4 (4096 blocks)

`crates/plank-world/tests/biome_cost.rs` (run with `nextest run --release -p plank-world
--test biome_cost --run-ignored all`), on a sandbox VM: 24 sections of an overworld chunk,
each filled with 16 distinct biomes, then every entry read back; 100 rounds. Heap is the
packed longs plus the indirect palette's capacity. The 26.3 row is the same test at the base
commit `de681a55` (before) and on this branch (after).

| Version | Biome container | Heap per loaded chunk | Fill + read per chunk |
|---|---|---:|---:|
| 26.3 | 64 cells, 16 biomes (4-7 bits) | 1,536 B | 3.60 ms before, 3.39 ms after |
| 26.4 | 4096 blocks, 16 biomes (4 bits) | 50,880 B | 5.13 ms |

- A 26.4 section pays for 4096 entries: 33x the biome memory of a 26.3 chunk in this mixed
  pattern (up to ~100 KiB per chunk at 8 bits), and about 1.5x the fill+read time.
- 26.3 is unchanged: the two runs differ by less than the sandbox's run-to-run noise.
- This is the container's own cost, not whole chunk generation: the 26.4 generation step that
  fills the 4096 entries from the noise biomes is wired in `plank-worldgen`, and a full
  generated-chunk timing follows once it is.

## 2026-12-17 - The 26.4 biomes step (`biome_step_cost`)

`crates/plank-worldgen/tests/biome_step_cost.rs`, debug test profile, nine overworld chunks around (0, 0), seed 1234567890, on a sandbox VM: the base commit `de681a55` (no upscale; sections keep the 64 noise biomes) against this branch (each section upscaled to 4096 block biomes).

| Variant | Seconds for 9 chunks | Per chunk |
|---|---:|---:|
| base `de681a55` | 6.42 | 713 ms |
| this branch, run 1 | 6.61 | 735 ms |
| this branch, run 2 | 6.46 | 718 ms |

The step costs at most a few ms per generated chunk, inside the sandbox's run-to-run noise; the 4096 containers themselves cost 50,880 bytes per mixed chunk (the section table above).

## 2026-12-18 - The 26.4 upgrade biomes step in release, and tick time on a first flyover

`crates/plank-worldgen/tests/biome_step_cost.rs` (`upgrading_a_stored_chunk`), release build
from a cold cache, seed 1234567890: one stored overworld chunk (24 sections, 98,304 blocks)
through the generator entry the chunk manager's retrogen work calls. The stored noise cells
are prepared before the timing, the way the manager has them from the decoded containers
when the pool work starts, so the number is the zoom itself. Three rounds over disjoint 3x3
groups (a stored chunk's cells are answered once in a real upgrade):

| Round | 9 chunks | Per chunk |
|---|---|---:|
| 1 | 2.42 ms | 0.27 ms |
| 2 | 5.39 ms | 0.60 ms |
| 3 | 6.95 ms | 0.77 ms |

The spread is the uniform-corner shortcut: where a section's neighbouring cells all carry
the same biome the nearest-corner search is skipped. Full 26.4 generation of the same nine
chunks measured 83 ms per chunk in the same build, so the step is about one percent of
generating a chunk and runs in the generation pool, off the tick thread.

Tick time while a player first crosses an upgraded world: a release server in 26.4 mode on
an upgraded 26.3 world (view distance 3), a creative player teleported in 32-block hops from
x=-64 to x=80 at z=0, five seconds at each stop, `/plank tps` read after every hop. The
reported tick times stayed at 0.5-0.6 ms average (min 0.4 ms) with the worst single tick in
each 5 s window between 1.1 ms and 4.6 ms, against a standing-still baseline of 0.6 ms
average in the same session; TPS stayed 20.0 throughout. The still-owing and kept-form
chunks at the edge of the view do not stall the tick: they are answered from the pool and
the file, not by polling on the tick thread.

## 2026-12-18 - 26.4 mode generation costs: biome collection, the flags table, the upscale writes

Base `5659a947` (the integration head merged before measuring), then three steps in order:
collecting a chunk's occurring biomes from its packed storage instead of reading every
cell; resolving the running version's block-flags table once per write operation instead
of per block; and packing each upscaled section's container directly with its cell and
section buffers reused on the generation worker's thread. Arms BASE (base), BASE2 (base
again, the noise band), S1, S12 and S123 (all three), plus BASE and S123 in 26.3 mode;
seed 1234567, server pinned to 4 CPUs, three blocks per cell with rotated arm order, on a
6-vCPU cloud VM. Primary metric: server user+sys CPU per unique chunk. Every run sent the
expected chunk set (bulk 4,225 in the square, view 3,725 received and 4,489 FULL on disk).

CPU ms/chunk, paired ratios (median [min-max] over blocks):

| cell | BASE | BASE2/BASE (noise) | S1/BASE | S12/S1 | S123/S12 | S123/BASE |
|---|---:|---:|---:|---:|---:|---:|
| bulk r32 w1 (26.4) | 18.28 | 1.002 [1.000-1.004], band 0.4 % | 0.846 [0.844-0.848] | 0.990 [0.989-0.995] | 0.994 [0.989-1.003] | 0.836 [0.831-0.837] |
| bulk r32 w4 (26.4) | 25.50 | 0.995 [0.990-1.005], band 1.0 % | 0.842 [0.840-0.847] | 0.987 [0.984-0.996] | 0.995 [0.993-0.998] | 0.832 [0.825-0.832] |
| view r32 default (26.4) | 19.90 | 0.999 [0.993-0.999], band 0.7 % | 0.915 [0.913-0.917] | 0.992 [0.982-1.000] | 0.992 [0.989-0.999] | 0.899 [0.899-0.903] |

Absolute medians (CPU ms/chunk): bulk w1 BASE 18.28, S1 15.45, S12 15.37, S123 15.28;
bulk w4 BASE 25.50, S1 21.42, S12 21.14, S123 21.04; view BASE 19.90, S1 18.17, S12 18.16,
S123 17.96. Wall time follows CPU in every cell (S123/BASE 0.827 / 0.840 / 0.896).

- Collecting the occurring biomes is the large step: about 16 % of bulk CPU and 9 % of
  view CPU in 26.4 mode, beyond the band and in the same direction in every block.
- Resolving the flags table once per operation: about 1 % in bulk (beyond the w1 band of
  0.4 % and the w4 band of 1.0 %), 0.8 % in view.
- Packing the upscaled sections directly on reused buffers: 0.5-0.8 % median, beyond the
  view band (0.7 %) with every block below 1 there; the other two cells sit at their
  bands. 26.4 bulk CPU ends about 16-17 % below the base (view 10 %), which closes most
  of the 26.4-over-26.3 gap measured for the base head (18.28 against 14.70 ms/chunk in
  bulk w1, 25.50 against 19.93 in bulk w4, 19.90 against 17.40 in view).

26.3 mode did not get slower: S123/BASE CPU 0.982 [0.967-0.985] in bulk w1, 0.980
[0.977-0.982] in bulk w4 and 0.988 [0.981-0.997] in view.

Peak RSS (median of the per-run highs): bulk w1 BASE 398 MiB, S123 400 MiB (S123/BASE
1.005 [1.004-1.006], band 0.3 %; +2 MiB absolute per block: 398/398/397 against
400/400/400); bulk w4 BASE 533, S123 541 (1.016 [0.994-1.017], band 2.7 %); view BASE 648,
S123 644 (0.999 [0.993-1.002], band 0.7 %). The 50-bot footprint cell (50 idle bots, 4
CPUs, 26.4 mode, three blocks): RSS at the bots moment BASE median 319.13 MiB, BASE2
300.51 (band 5.96 %), S123 317.59; S123/BASE 1.010 [0.929-1.043], inside the band - no
measurable RSS change in either direction, and mean tick time likewise inside its band
(BASE 6.85 ms, S123 6.50 ms, band 6.94 %). Region files: 40.4 MiB in every 26.4 arm and
36.3 MiB in 26.3, as at the base.

## 2026-12-19 - Chunk biome sets: scanned once per proto chunk, then word by word

Base `d8afe182`, then two steps for the biome set a decoration collects from the nine
chunks around its centre: remember each proto chunk's occurring set (computed once on
first ask and kept with the proto chunk, whose biomes no later step writes), then scan
the packed storage word by word with an early exit once every palette index is marked
(exact because a container test pins that no constructor leaves a storage value past
its palette). Arms BASE (base), BASE2 (base again, the noise band), S2 (the remembered
set) and S23 (both steps), plus BASE and S23 in 26.3 bulk w1; seed 1234567, server
pinned to 4 CPUs, three blocks per cell with rotated arm order, on a 6-vCPU cloud VM.
Primary metric: server user+sys CPU per unique chunk. Every run sent the expected chunk
set (bulk 4,225 FULL, view 3,725 received and 4,489 FULL).

CPU ms/chunk, paired ratios (median [min-max] over blocks):

| cell | BASE | BASE2/BASE (noise) | S2/BASE | S23/S2 | S23/BASE |
|---|---:|---:|---:|---:|---:|
| bulk r32 w1 (26.4) | 15.16 | 0.998 [0.997-1.004], band 0.4 % | 0.940 [0.936-0.941] | 0.986 [0.982-0.991] | 0.927 [0.924-0.928] |
| bulk r32 w4 (26.4) | 21.21 | 0.998 [0.997-1.001], band 0.3 % | 0.934 [0.930-0.936] | 0.992 [0.992-0.994] | 0.926 [0.924-0.928] |
| view r32 default (26.4) | 17.81 | 0.998 [0.997-0.999], band 0.3 % | 0.963 [0.958-0.966] | 0.996 [0.992-0.998] | 0.955 [0.955-0.962] |
| bulk r32 w1 (26.3) | 14.28 | - | - | - | 0.993 [0.992-0.997] |

Absolute medians (CPU ms/chunk): bulk w1 BASE 15.16, S2 14.25, S23 14.04; bulk w4
BASE 21.21, S2 19.84, S23 19.68; view BASE 17.81, S2 17.13, S23 17.02; 26.3 bulk w1
BASE 14.28, S23 14.17. Wall follows CPU (S23/BASE 0.925 / 0.935 / 0.954 in the 26.4
cells). The remembered set is the large step (about 6 % of bulk CPU and 4 % of view
CPU, beyond every band and in the same direction in every block); the word scan adds
about 1 % in bulk and 0.4 % in view, beyond the bulk bands and by a hair in view.
26.3 mode did not get slower.

Peak RSS (medians): bulk w1 BASE 399 MiB, S23 400 (ratio 1.001, band 0.1 %); bulk w4
BASE 543, S23 530 (block 2 read 542 MiB in every arm); view BASE 647, S23 651 (1.006
[1.003-1.007], band 0.8 %; per block 647/647/649 against 651/651/651, inside the 1 %
allowance that applies with a clear CPU win). The rise is the remembered set itself:
one short sorted slice per retained proto chunk, dropped with the chunk, with no
retention beyond the chunk's lifetime in the decoration window or the finished cache.
Region files: 40.4 MiB median in every 26.4 arm and 36.3 MiB in 26.3.

## 2026-12-19 - Bulk pregeneration margin rebuilds: retention candidates rejected

Seed 1234567, server pinned to 4 CPUs on a 6-vCPU cloud VM, 4,225 chunks in bulk r32.
A measurement-only counter on bulk w1 in 26.4 counted 4,831 asks: 4,489 fresh, 342
top-level re-asks of margin chunks (none served from the 1,024-entry finished cache;
first-to-re-ask distance 1,189-3,633 asks) and 201 decoration-window rebuilds. Two
retention candidates were measured in one block each and neither was kept:

- Dead-first eviction at the same 1,024-entry capacity (the oldest finished chunk
  whose 5x5 neighbourhood is fully decorated leaves first): CPU ratios against the
  base of 0.938 in bulk w1 26.4 (duplicate-base band 0.3 %), 0.986 in bulk w4, 1.008
  in view and 0.951 in bulk w1 26.3. Peak RSS in bulk w1 rose from 399.0 to 404.6 MiB
  (+1.4 %, past the 1 % allowance). Decompressed region payloads of region-border
  chunks differed from the base, with changed block states in the saved payloads: a
  kept copy is the chunk as first decorated through its neighbours' windows, a
  rebuild is the chunk a fresh generator builds, and the two differ on border
  chunks, so serving kept copies at the top level is not bit-identical. Dropped.
- The same eviction with top-level re-asks always rebuilt (kept copies only answer
  decoration windows), measured on the newer base: CPU ratios 0.996 in bulk w1 26.4
  (band 0.3 %), 1.065 in bulk w4, 0.998 in view and 0.996 in bulk w1 26.3; peak RSS
  in bulk w1 +1.2 %. No win beyond noise in w1 and a w4 regression. Dropped.

Region files measured 40.4 MiB in every 26.4 arm and 36.3 MiB in 26.3 in both
measurements. File sizes alone did not prove payload identity; the payloads above
were compared decompressed, by chunk position.

## 2026-12-19 — Nearby-player buckets updated only on change

The natural-spawning player buckets (each eligible player's 17x17 chunk area, per-player
category counts and cancellation backoff) were rebuilt from scratch every tick. They now
persist between ticks: a tick updates only the buckets of players whose chunk or
eligibility changed, carries backoff over by player id when the player list changes, and
still decays backoff once per tick for every player. Equivalence is pinned by a test that
drives both the old rebuild (kept in the test as the reference) and the new code through
6,000 random ticks of joins, leaves, moves, spectator switches, deaths and record calls,
comparing owners, allowance, counts and backoff after every tick.

Arms BASE (the base head), BASE2 (BASE again, the noise band) and S (with the change), in
rotated order over three blocks per cell, on a 6-vCPU cloud VM with the server pinned to
4 CPUs; idle cells use 50 or 10 standing bots (70 s measured window after joining), the
explore cell 10 walking bots over 600 ticks. Primary metric: main-thread CPU ms per
50 ms tick over the measured window (thread CPU time between window markers); the band is
the largest |BASE2/BASE-1| over the blocks.

| cell | BASE main ms/tick (median) | band | S/BASE main (median [min-max]) | S/BASE total CPU | S/BASE MSPT mean |
|---|---:|---:|---:|---:|---:|
| idle50 (26.4) | 6.98 | 2.0 % | 0.926 [0.912-0.931] | 0.936 | 0.914 |
| idle10 (26.4) | 3.71 | 3.3 % | 0.957 [0.906-0.970] | 0.955 | 0.939 |
| explore10 (26.4) | 5.77 | 5.3 % | 0.953 [0.937-0.994] | 1.005 | 0.959 |
| idle50 (26.3) | 7.68 | 4.1 % | 0.928 [0.885-0.934] | 0.948 (band 11.9 %) | 0.930 |

- Idle50 saves about 0.5 ms of main-thread CPU per tick in both modes, beyond the band
  and in the same direction in every block; idle10 saves about 0.16 ms/tick, also beyond
  its band. In the explore cell the main-thread saving is inside the band (say so plainly:
  no measurable main-thread win there, and no regression beyond noise in total CPU, MSPT
  p95/p99 or peak RSS); mean MSPT there is lower (band 1.6 %).
- Peak RSS (median over blocks): idle50 26.4 BASE 340 MiB, S 323 MiB (ratio 0.903, inside
  a wide 16 % duplicate band at this cell); idle10 BASE 253 MiB, S 253 MiB (0.999);
  explore10 BASE 409 MiB, S 411 MiB (1.007, within the 1 % allowance that applies with a
  clear CPU win; per block 408/408/409 against 412/411/408 MiB); idle50 26.3 BASE
  285 MiB, S 287 MiB (median paired ratio 0.972, band 4.5 %). No other cell shows an RSS
  rise beyond its band.

## 2026-12-19 - Biome section packing: one pass in `from_values`

Base `63c5341d`, one step: `PalettedContainer::from_values` (crates/plank-world) now
assigns each cell its palette index while building the first-occurrence palette in one
pass, then packs the recorded indices word by word, instead of scanning the palette
again per cell and writing every cell through the bit storage. Palette order, bits per
entry, storage words and every serialized byte are unchanged (pinned by the randomized
equivalence test against cell-by-cell writes and by the generated-section byte test).
Arms BASE (base), BASE2 (base again, the noise band) and S (the change); seed 1234567,
server pinned to 4 CPUs, three blocks on separate fresh VMs of the same type rotating
the arm order. Primary metric: server user+sys CPU per unique chunk.

CPU ms/chunk, paired ratios (median [min-max] over blocks):

| cell | BASE | BASE2/BASE (noise) | S/BASE |
|---|---:|---:|---:|
| bulk r32 w1 (26.4) | 14.07 | 0.998 [0.992-0.999], band 0.8 % | 0.988 [0.988-0.994] |
| bulk r32 w4 (26.4) | 19.99 | 1.001 [0.997-1.003], band 0.3 % | 0.996 [0.989-0.997] |
| view r32 default (26.4) | 17.42 | 1.000 [0.994-1.010], band 1.0 % | 0.994 [0.994-0.996] |
| bulk r32 w1 (26.3) | 14.35 | 1.000 [0.996-1.002], band 0.4 % | 0.991 [0.985-0.999] |

The win is beyond the band in both 26.4 bulk cells (about 1.2 % in bulk w1, 0.4 % in
bulk w4) and in 26.3 bulk w1 (0.9 %); the view cell moves the same way but sits inside
its 1.0 % band. Every run sent the expected chunk set (bulk 4,225 FULL; view 3,725
received, 4,489 FULL) with identical region file bytes per mode (40.4 MiB 26.4, 36.3
MiB 26.3). Peak RSS stays within its bands (S/BASE 1.001 in bulk w1, 1.001 in bulk w4,
1.004 in view; largest band 0.7 %).

## 2026-12-19 - glibc arena cap and trim threshold: measured, not kept

Base `8d329310`. glibc keeps up to 8 arena reservations per online CPU and trims a heap
top only past 128 KiB, so pages a join or generation burst touched stay resident across
many arenas. Arms BASE (base), BASE2 (base again, the noise band) and the arena/trim
combinations (arena max 2 or 4 with a trim threshold of 64 KiB or 128 KiB, set through
the environment for the grid), and then the best combination built into the server
process (arena max 2, trim 128 KiB, set before any thread starts). 26.4 mode, seed
1234567 (footprint and mobs fixtures keep their own seeds), server pinned to 4 CPUs,
three blocks per cell with rotated arm order, on a 6-vCPU cloud VM. Every run sent the
expected chunk set (bulk 4,225 in the square, view 3,725 received).

Grid, footprint cell (0 and 50 idle bots), medians over three blocks: at 50 bots RSS
BASE 306.7 MiB, BASE2 304.7 (band 15.9 % - one duplicate run read 336.8), arena 2/64 KiB
281.9, arena 2/128 KiB 274.3, arena 4/64 KiB 282.1, arena 4/128 KiB 303.6; every
combination read below BASE in every block except arena 4/128 KiB (above in one block).
Fresh-boot RSS: BASE 97.4, arena 2 (either trim) about 73.7, arena 4/128 KiB 83.0, arena
4/64 KiB 86.2, so the fresh saving is the arena count; the trim threshold made no
consistent difference at 50 bots. All four combinations joined 50 bots 3.6-4.9 % slower
than BASE (band 2.7 %) and spent 1.9-2.2 % more CPU reaching the first Done (band 0.2 %).

The built-in candidate (arena 2, trim 128 KiB) against BASE/BASE2 in every cell. The
setting took effect as the environment arms measured (fresh RSS 73.7 median, as the
grid's arena-2 arms). RSS at the bots moment: 0 bots (fresh) 96.5 -> 73.7; 10 idle bots
248.0 -> 231.0 (ratio 0.934, band 0.4 %); 50 idle bots 318.5 -> 274.1 (ratio 0.861
[0.856-0.940], band 9.4 %) - beyond the band at every bot count. Chunk generation peak
RSS also fell (bulk w1 399 -> 359 MiB, w4 541 -> 497, cold view 651 -> 626) and the
mobs-2200 peak fell from about 570 to about 495 MiB (ratio 0.873, band 1.4 %). But the
CPU cost is everywhere beyond its band: chunk generation CPU per chunk rose 12.4 % in
bulk w1 (14.13 -> 15.93 ms, band 0.2 %), 11.7 % in bulk w4 (19.72 -> 22.03, band 0.3 %)
and 14.1 % in cold view (17.25 -> 19.68, band 0.7 %); mobs CPU per tick rose 2.9 %
(band 2.8 %) and mean tick time 3.0 % (band 2.9 %, p95 +6.4 %); in the footprint cell
the 50-bot join took 3.2 % longer (band 1.4 %), the 10-bot join 6.4 % (band 1.5 %) and
the fresh boot 2.0-2.4 % more CPU (bands 0.4-0.9 %), with the bots-window CPU share and
mean tick time inside theirs. Fresh-start wall to Done (4.8 -> 5.0 s median, ratio
1.052) stayed inside its 21 % band. With two arenas the generation workers, the join
path and the tick contend on the same allocator locks; the resident-memory saving is
real but the CPU cost is not noise, so the server keeps the glibc defaults and no
setting was added. A trim-only variant (default arena count) was not measured.

## 2026-12-19 - Version rewrite: precomputed mappings, then borrowed untouched packets

Base `8d329310`, then two steps that remove the per-packet work around the payload
codecs: the packet-id classification (target id, needs-payload-work) precomputed once
per version pair and indexed by id instead of two linear scans by name, and then a
no-copy path (a packet that needs no payload work and keeps its id is borrowed, an
id-only change copies once, and the id translator is built only for a payload packet).
Arms BASE (base), BASE2 (base again, the noise band), S2 (the mappings) and S23 (both
steps); cells mobs in 26.3 mode, mobs in 26.4 mode and explore in 26.3 mode, server
pinned to 4 CPUs, three blocks per cell with rotated arm order, on a 6-vCPU cloud VM.
Primary metric: network IO-thread CPU in ms/tick. KiB/s stayed within its band in
every cell (mobs 26.3: S23 0.994, band 2.9 %; mobs 26.4: 0.999, band 0.9 %; explore:
1.002, band 0.1 % at the median), so the same bytes were sent.

Network IO CPU ms/tick, medians over blocks:

| cell | BASE | BASE2/BASE noise band | S2/BASE | S23/BASE | total CPU S23/BASE |
|---|---:|---:|---:|---:|---:|
| mobs (26.3) | 7.00 [6.71-7.02] | band 6.1 % | 0.736 [0.713-0.763] | 0.662 [0.634-0.689] | 0.947 [0.940-1.083], band 5.7 % |
| mobs (26.4) | 4.68 [4.64-4.69] | band 0.9 % | 0.827 [0.796-0.841] | 0.769 [0.768-0.770] | 0.978 [0.956-0.985], band 1.6 % |
| explore (26.3) | 4.01 [3.94-4.05] | band 2.5 % | 0.969 [0.953-0.996] | 0.960 [0.947-0.973] | 0.987 [0.975-0.992], band 2.2 % |

Both steps are beyond their band on the IO threads in every cell and every block, so
both stay. Total CPU follows in 26.4 mode; in 26.3 mode its median win sits inside
its band because one of the three blocks shows a main-thread outlier in the later
arms (IO fell there too), and in explore the total is within its band while the IO
threads (about a seventh of the total there) fall. Absolute IO medians: mobs 26.3
BASE 7.00, S2 4.99, S23 4.44 ms/tick; mobs 26.4 BASE 4.68, S2 3.84, S23 3.59; explore
BASE 4.01, S2 3.88, S23 3.83. For orientation against the single-version build
measured earlier (the multi-version head then stood at 2.573x its network CPU in the
mobs cell), S23 leaves the 26.3 network threads at about 1.7x that level: the scans,
the double copy and the per-packet translator are gone, and what remains is the
payload codecs themselves plus framing. Peak RSS medians moved by at most +0.3 %
(mobs 26.3 S2; S23 +0.1 %, mobs 26.4 -0.9 %, explore +0.1 %), inside the 1 %
allowance that applies with a clear CPU win; the mappings are a few hundred entries
per version pair, built once and shared.
## 2026-12-19 - End biome fill: the islands erosion sampled once per chunk

Base `714231981`; two steps: sample the End router's `erosion` once per biome fill
(the source asks for it at one chunk-derived column, and the islands function ignores
Y) and reuse it for every cell of that fill, in the direct fill, the stored-cells fill
and the 26.4 upscale that reads them; then memoise the islands height per section
inside one volume call. Arms BASE (base), BASE2 (base again, the noise band), S (the
once-per-fill sample) and SB (both steps); seed 1234567, server pinned to 4 CPUs,
three blocks per cell with rotated arm order, on a 6-vCPU cloud VM. The End squares
are pregenerated through the world-start path with its in-process CPU ticks; the
overworld control is the bulk square through the real server. Every run produced the
full square (End squares 1,089 FULL, bulk 4,225 FULL, none missing), and the
decompressed chunk payload of every chunk (sha256 by position, chunk region tree
only) was identical to BASE in every cell, block and arm.

CPU ms/chunk, paired ratios (median [min-max] over blocks):

| cell | BASE | BASE2/BASE (noise) | S/BASE | SB/S |
|---|---:|---:|---:|---:|
| End outer (100,100) r16 w1 (26.4) | 38.22 | 1.001 [0.999-1.002], band 0.22 % | 0.075 [0.074-0.075] | 1.000 [1.000-1.000] |
| End outer (100,100) r16 w4 (26.4) | 50.43 | 0.999 [0.974-1.000], band 2.59 % | 0.079 [0.079-0.080] | 0.998 [0.998-1.000] |
| End outer (100,100) r16 w1 (26.3) | 37.46 | 1.000 [1.000-1.000], band 0.05 % | 0.059 [0.059-0.060] | 1.000 [0.996-1.004] |
| End main (0,0) r16 w1 (26.4) | 1.44 | 1.006 [1.006-1.006], band 0.64 % | 1.000 [1.000-1.006] | 1.000 [0.975-1.013] |
| bulk r32 w1 (26.4, control) | 14.09 | 1.002 [0.997-1.004], band 0.43 % | 1.001 [0.998-1.006] | 1.002 [0.996-1.007] |

Absolute medians (CPU ms/chunk): End outer w1 BASE 38.22, S 2.86, SB 2.86; outer w4
BASE 50.43, S 3.99, SB 3.98; outer 26.3 BASE 37.46, S 2.21, SB 2.20; main BASE 1.44,
S 1.44; bulk BASE 14.09, S 14.09, SB 14.19. Wall follows CPU at the outer cells
(S/BASE 0.069 w1, 0.073 w4, 0.056 in 26.3) and is unchanged elsewhere.

- Sampling once per fill removes about 92-94 % of outer-island CPU in both versions
  and at both worker counts, beyond every band and in the same direction in every
  block, with no change at the main island or in the overworld control. Kept.
- The per-section memo in a volume is within noise everywhere (SB/S medians 0.998
  to 1.002, well inside the bands): the volume shapes the terrain fill asks for
  touch distinct sections. Rejected and reverted.

Peak RSS medians (whole process): bulk BASE 401 MiB, S 400; End outer w1 BASE 136,
S 133; outer w4 BASE 148, S 147; outer 26.3 BASE 126, S 125; main BASE 118, S 119
MiB. Sporadic higher readings of the same size occur in every arm, BASE included.
No state is retained between fills, so there is no new standing allocation.

## 2026-12-19 - Tick snapshots: one block read directly, rules and spawn protections cached

Base `63c5341d`. The shoulder check read one block through a whole level snapshot built
per player per tick; the game-rule snapshot was rebuilt (about forty linear rule scans)
for every snapshot; and spawn protections were recomputed, with an op lookup per player,
for every snapshot. Now the shoulder check reads the feet block straight from the chunk
manager (the same answer the snapshot's `state` gives: air for an unloaded chunk or a
position outside its height), the rule snapshot is rebuilt only when the rule store's
version moved (every successful write bumps it, loading starts with none cached, and a
level switch swaps snapshot and version together), spawn protections are cached keyed on
the admin lists' publish generation, the world spawn, the data version and the players'
(connection, UUID, level), and the living tick no longer builds the snapshot players it
discards (it hands its own facts to the view). Measured on a 6-vCPU cloud VM, server
pinned to 4 CPUs, three blocks per cell with rotated arm order (BASE, BASE2 = base again
for the noise band, S), cold release builds, no cache. Primary metric: main-thread CPU
per 50 ms tick from an external per-thread sampler over the marked window.

Main-thread ms/tick, paired ratios (median [min-max] over blocks):

| cell | BASE | BASE2/BASE (noise) | S/BASE |
|---|---:|---:|---:|
| idle50 26.4 | 7.584 | 0.984 [0.950-1.044], band 5.0 % | 0.921 [0.883-0.941] |
| idle50 26.3 | 6.942 | 1.003 [1.000-1.032], band 3.2 % | 0.937 [0.925-0.946] |
| idle10 26.4 | 3.485 | 1.000 [0.982-1.232], band 23.2 % | 0.977 [0.963-1.094] |
| explore10 26.4 | 5.967 | 1.001 [0.979-1.010], band 2.1 % | 1.021 [0.980-1.025] |

At idle50 the saving is beyond the band in both modes and in the same direction in every
block (about 0.45 ms/tick in 26.4, 0.45 ms/tick in 26.3); total process CPU and MSPT mean
follow (idle50 26.4: 0.936 and 0.920). Idle10 is inside its (wide, duplicate-driven) band:
no measurable win and no regression beyond noise. Explore10's main-thread median sits on
its band (deviation 2.1 % against a 2.1 % band): no measurable win there, and no
regression in the primary metric beyond the band; its total CPU is generation-quiet
duplicates against a noisier candidate arm (median 1.019, per block 1.019/0.981/1.025).

Peak RSS (sampler VmHWM highs, median paired S/BASE): idle50 26.4 1.049 [0.999-1.094]
(BASE 299-319 MiB, S 299-342 MiB; the duplicate band at this cell is 5.6 %, so the rise is
inside the noise, but it is above the 1 % allowance and is reported as measured; the
retained structures are the protections map and its key list, O(players) and a few KiB at
50 players, so the spread is allocator and boot-path variance rather than the caches);
idle50 26.3 1.013 (band 2.9 %); idle10 0.981; explore10 1.004 (+1.8 MiB on the 416 MiB
median of the block values).

## 2026-12-19 - Fresh start: stronghold ring searches prefetched in the background

Base `63c5341d`. The concentric-ring positions of a fresh world are started as soon as
the server configuration exists (seed, noise settings and biome source are all known
before the world is opened), on background threads sized to leave cores for the
start-up work they overlap, and joined where a placement first needs them - instead of
blocking the first terrain chunk of the spawn spiral. The computation, its candidates
and their forked randoms are unchanged, pinned by hash per seed and version. Arms BASE,
BASE2 (base again, the noise band) and S (the candidate); seed 1234567890, the official
jar pre-seeded, templates cold, server pinned to 2 or 4 CPUs, three blocks with rotated
arm order, on a 6-vCPU cloud VM. Metrics: wall exec to Done and to first login, server
user+sys CPU to Done; spawn point and chunks on disk after a no-join stop must (and do)
match the base in every run (0 chunk entries before any join, spawn (0, 71, 0)).

Paired ratios S/BASE (median [min-max] over blocks); BASE2/BASE is the noise band:

| cell | BASE wall to Done | S/BASE wall | S/BASE CPU | band (wall / CPU) |
|---|---:|---:|---:|---:|
| 26.4, 2 CPU | 3.564 s | 0.903 [0.896-0.909] | 0.992 [0.988-1.002] | 1.64 % / 1.77 % |
| 26.4, 4 CPU | 2.745 s | 0.818 [0.810-0.824] | 0.899 [0.896-0.905] | 3.0 % / 2.17 % |
| 26.3, 2 CPU | 3.543 s | 0.896 [0.892-0.900] | 0.990 [0.988-0.996] | 7.93 % / 1.17 % |
| 26.3, 4 CPU | 2.717 s | 0.816 [0.814-0.839] | 0.900 [0.900-0.902] | 4.54 % / 3.19 % |

Wall to Done falls 10 % (1 physical core) to 18 % (2 cores) in every block and cell,
beyond every band (the 26.3 2-CPU wall band carries one slow duplicate run); wall to
first login falls 7-15 % likewise. CPU to Done does not rise in any cell (0.990-0.992
at 2 CPUs, 0.899-0.900 at 4 CPUs, where the base's own ring threads contended on SMT
siblings). The spawn spiral segment falls from 1.30 s to 0.45 s at 4 CPUs and from
2.12 s to 1.17 s at 2 CPUs; the asset segment (jar verify, language, cold template
conversion) stretches under the sharing (1.36 s to 1.69 s at 4 CPUs) and is now the
critical path before the spiral - the next fresh-start item, not changed here.

Peak RSS sampled to Done (medians): 26.4 2 CPU BASE 89,664 KiB, S 93,400 (BASE2 84,788);
26.4 4 CPU BASE 89,752, S 92,668 (BASE2 84,696); 26.3 2 CPU BASE 82,128, S 92,072 (BASE2
89,816); 26.3 4 CPU BASE 89,476, S 91,340 (BASE2 89,740). The candidate runs sit in the
high mode (91-93 MiB in every run) while the two base arms of the same binary spread
82-91 MiB between runs, so the median rise (2-12 % by cell) is inside the same-binary
spread at 2 of 4 cells and above it at the 26.3 2-CPU cell; the retained memory is the
prefetch thread's transient settings and biome tables plus allocator arenas held while
it runs beside the template conversion, all dropped when the searches finish.

Session peak RSS (the hand-off measure): on the newer base, fresh start then the
footprint cell's 10 idle bots (join, settle, 120 s window), 26.4 at 4 CPUs, three
blocks rotated, BASE/BASE2/S. Peak VmHWM over the whole run (medians): BASE 259,464 KiB
[257,940-259,800], BASE2 259,508 (paired band 1.09 %), S 254,988 [254,592-255,392] -
the candidate's session peak is 1.7 % below the base median, inside the 1 % allowance
with room; bots-window end RSS is 247-250 MiB in every arm. The startup transient
remains visible 30 s after Done with no player (S 101,576 KiB vs BASE 92,404, band
0.6 %) and at the end of the fresh idle window (S 99.3 MiB vs BASE 90.3 MiB), but it
does not raise the session peak the allowance protects. Wall to Done in the same runs
(BASE 2.83-2.85 s): S 2.31-2.33 s, the same win as above on the new base. Exactness of
the prefetch path is now pinned across presets (normal, large_biomes, amplified,
single_biome_surface), five seeds and both versions, across thread budgets 1/2/full,
with a fingerprint guard that falls back to the synchronous computation whenever a
prefetch's seed, biome source or set table does not match the installing generator;
the 26.4 ring pins moved when the scoped searches started reading the caller's
version instead of the process default (26.3 pins unchanged, spawn/structure goldens
unchanged).

## 2026-12-20 - Fresh start: structure templates read once and converted in parallel

Base `714231981`, candidate `ca2633ecb`: at startup the jigsaw pool discovery previously read
and decoded every template once to find its pools, and the main loop then read each template
again to convert it, all on the main thread (~1.23 s). The discovery scan now converts each
template it reads (collecting its pools from the same decoded form), the remaining feature and
legacy templates are converted afterwards, and the decoding/conversion runs on scoped threads
sized to the available processors with output ordered by id, so the converted table, the cache
file names and every cache byte are unchanged (the pinned table and cache hashes of both
versions are covered by a test). Measured on a 6-vCPU cloud VM with the fresh-world kit (seed
1234567890, jar pre-seeded, template table cold; arms BASE, BASE2 duplicate, S; three blocks
with rotated order; server pinned to 2 or 4 CPUs). Paired S/BASE ratios (median [min-max]):

| cell | wall exec->Done | band wall | CPU to Done | band CPU | template phase (BASE -> S) |
|---|---:|---:|---:|---:|---:|
| 26.4, 2 CPU | 0.866 [0.859-0.872] | 0.6 % | 0.931 [0.925-0.942] | 0.8 % | 1.227 s -> 0.745 s |
| 26.4, 4 CPU | 0.758 [0.654-0.769] | 14.4 % | 0.899 [0.899-0.904] | 1.0 % | 1.230 s -> 0.566 s |
| 26.3, 2 CPU | 0.848 [0.766-0.866] | 11.2 % | 0.922 [0.907-0.943] | 3.0 % | 1.246 s -> 0.742 s |
| 26.3, 4 CPU | 0.760 [0.754-0.766] | 2.1 % | 0.892 [0.882-0.907] | 1.7 % | 1.247 s -> 0.565 s |

(The wide wall bands at 4 CPUs in 26.4 and 2 CPUs in 26.3 each carry one slow duplicate-arm
run; the template phase itself agrees within ~1 % between the duplicate bases.) With the
template cache warm, wall and CPU to Done are unchanged (paired SW/BASEW wall 0.997-1.061 over
the cells, the 26.3 2-CPU median carrying two runs whose spawn segment stalled outside the
unchanged template path; the warm template phase itself is identical). Spawn point
(0.5, 71.0, 0.5) and the no-join disk state (0 chunk entries at Done and after a stop without a
join) are identical in every arm, version and block, and every cache file's SHA-256 is
identical between arms (templates files `fb182416...` for 26.3, `52496db7...` for 26.4).

Peak RSS to Done (medians): lower at 2 CPUs (26.4: 87,288 vs 91,280 KiB; 26.3: 86,100 vs
89,932), higher at 4 CPUs (26.4: 98,496 vs 91,284 KiB, +7.9 %; 26.3: 97,956 vs 90,656, +8.1 %;
about +7.2 MiB of parallel conversion working set). In a longer session at 26.4/4 CPUs (fresh
start, idle windows, restart, then 10 bots holding 120 s; three blocks) the session peak VmHWM
is below the base (paired S/BASE 0.992 [0.966-0.996], band 0.7 %; medians 254,272 vs 260,408
KiB) and the bots-window end RSS matches (0.992); the conversion transient still shows 30 s
after Done with no player (99,240 vs 93,260 KiB, +7.0 %) without raising the session peak.

## 2026-12-20 - Surface program loop: prepared conditions and slice walk (rejected)

Base `714231981`; arms BASE (base), BASE2 (base again, the noise band) and S on a
6-vCPU cloud VM, seed 1234567, server pinned to 4 CPUs, three rotated blocks. Cells:
26.4 bulk r32 w1/w4, cold view r32, 26.3 bulk r32 w1, and a 26.4 nether bulk r16 w1
cell driven by a measurement-only pregen change that uses the nether level's own
generator. Primary metric: server user+sys CPU per unique chunk. Four forms of the
surface walk were measured and none was kept. (A) Conditions prepared once per
column in compact form (decided results for the column-fixed kinds, folded limits
and thresholds for the rest), evaluated lazily: inlined it cost +7 % in bulk w1 and
+21 % in the nether cell (one full block, all five cells slower: bulk w1 1.072, w4
1.038, view 1.070, 26.3 bulk 1.049); kept out of line it still cost +3.2 % in bulk w1
and +4 to +6 % in the nether cell in single-block smokes. A whole residual program
built per column (decided branches eliminated) cost +8.6 % in bulk w1 and +4.8 % in
the nether cell in a smoke, because building it prepares every condition in every
column, including branches this column's blocks never reach. (B) Walking the
remaining ops slice instead of a bounds-checked index fetch was neutral to within
noise in the 26.4 cells and 0.9 % slower in 26.3 bulk, beyond its band, over the
full three blocks:

| cell | BASE | BASE2/BASE (noise) | S/BASE (slice walk) |
|---|---:|---:|---:|
| bulk r32 w1 (26.4) | 13.99 | 1.003 [1.003-1.004], band 0.4 % | 0.997 [0.996-1.000] |
| bulk r32 w4 (26.4) | 19.72 | 0.996 [0.992-1.000], band 0.8 % | 0.995 [0.991-1.001] |
| view r32 default (26.4) | 17.04 | 1.000 [0.999-1.000], band 0.1 % | 1.002 [0.999-1.009] |
| nether bulk r16 w1 (26.4) | 7.03 | 1.001 [0.994-1.007], band 0.7 % | 1.004 [0.997-1.012] |
| bulk r32 w1 (26.3) | 14.15 | 1.000 [1.000-1.004], band 0.4 % | 1.009 [1.009-1.011] |

Absolute medians (CPU ms/chunk): 26.4 bulk w1 BASE 13.99, S 13.95; w4 BASE 19.72,
S 19.66; view BASE 17.04, S 17.16; nether BASE 7.03, S 7.06; 26.3 bulk w1 BASE
14.15, S 14.27. Peak RSS stayed within band in every cell (S/BASE medians 0.998 to
1.002). Decompressed chunk payloads were identical by position to BASE in the
single-worker bulk cells (4,225 chunks in both versions, 1,089 in the nether) in
every block; the four-worker bulk cell differed between duplicate base runs as
well (11 to 84 chunks), and the view cell's payloads differ run to run even for
the same binary (live chunk timestamps), with FULL counts identical (4,225 bulk,
1,089 nether, 3,725 received and 4,489 FULL in view). The slice walk needs no
bounds check by the builder invariant (every step moves forward), but in the
release build it buys nothing measurable, so the loop is left as it was.

## 2026-12-20 - Decoration window: fixed array storage instead of a hash map per decoration

Base `8ba1edd5d`. Each decoration built a fresh hash map of the 25 proto chunks around
its chunk and probed it for every block read and write a feature made. The finished-chunk
path now carries that 5x5 in fixed array storage indexed by the offset from the decorated
chunk, so a lookup is arithmetic; the proto chunks, the decoration order and the answers
for a chunk outside the window are unchanged. A pinned test decorates real chunks
(structures on, both versions, overworld and nether, seeds 0 and 1234567, plain and
negative coordinates and a located structure start chunk) through the map path and the
array path and compares every proto chunk of the 5x5 (chunk, ticks, spawned entities).
Arms BASE (base), BASE2 (base again, the noise band) and S (the change); seed 1234567,
server pinned to 4 CPUs, three blocks on separate fresh VMs of the same type rotating
the arm order. Primary metric: server user+sys CPU per unique chunk.

## 2026-12-20 - Ore placement inner loops: measured, not kept

Base `8ba1edd5d`. Arms BASE (base), BASE2 (base again, the noise band) and S (the
candidate); seed 1234567, server pinned to 4 CPUs, three blocks on separate fresh
VMs of the same type rotating the arm order, on a 6-vCPU cloud VM. Primary metric:
server user+sys CPU per unique chunk. The candidate combined, in order: the 26.4
per-column range buffers reused from the ore scratch instead of allocated per
placement; per-candidate state reads snapshotted per column (one chunk lookup per
column, a whole single-valued section segment filled at once), the target block
index resolved once per candidate instead of per rule leaf, squared Z offsets
computed once per sphere, covered column spans skipped once a sphere cannot widen
them, the first matching target reused within a column for a repeated state and
height signature, and (only where the air-exposure chance is zero, so no draw and
no neighbour read can observe the delay) a column's writes applied in one chunk
lookup at the column's end. A further step replaced the f64 square root and
floor/ceil span derivation with integer arithmetic (exact integer square root at
a power-of-two scale, with fallbacks to the f64 form near integer boundaries and
outside the proved ranges, pinned by a randomized comparison against the f64 form
over the reachable centre and remainder ranges); it measured 1.4 % slower in bulk
26.4 and was dropped first. Every configured ore feature of both versions was
pinned against an unchanged copy of the old placement over several seeds and
positions (including negative coordinates and chunk-border origins), comparing
every block around the origin, the return value and the random state.

CPU ms/chunk, paired ratios (median [min-max] over blocks):

| cell | BASE | BASE2/BASE (noise) | S/BASE |
|---|---:|---:|---:|
| bulk r32 w1 (26.4) | 13.97 | 0.998 [0.995-1.005], band 0.5 % | 0.980 [0.980-0.981] |
| bulk r32 w4 (26.4) | 19.59 | 0.999 [0.990-1.002], band 1.0 % | 0.988 [0.984-0.991] |
| view r32 default (26.4) | 17.05 | 0.999 [0.998-1.001], band 0.2 % | 0.991 [0.986-1.000] |
| bulk r32 w1 (26.3) | 14.16 | 1.000 [0.996-1.002], band 0.4 % | 0.982 [0.975-0.983] |
| nether bulk r16 w1 (26.4) | 7.19 | 0.980 [0.933-1.005], band 6.7 % | 0.946 [0.918-0.975] |

Absolute medians (CPU ms/chunk): bulk w1 BASE 13.97, S 13.68; bulk w4 BASE 19.59, S
19.37; view BASE 17.05, S 16.88; 26.3 bulk w1 BASE 14.16, S 13.88; nether BASE 7.19, S
6.89. The win is beyond the band in both 26.4 bulk cells (2.0 % and 1.2 %) and in 26.3
bulk (1.8 %), in the same direction in every block; the view median (0.9 %) is beyond
its band with one block exactly level, and the nether cell moves the same way in every
block inside its band (one base run is an outlier there). Peak RSS ratios stay inside
their bands (0.999-1.001), far under the 1 % allowance, and every run sent the expected
chunk set (bulk 4,225 FULL, view 3,725 received and 4,489 FULL, nether 1,089 FULL).
Decompressed chunk payloads in the single-worker cells are identical to the base in
every block (both versions and the nether); the four-worker and view cells differ
run to run for the base binary itself, at comparable counts.

## 2026-12-20 - Kept: beardifier sampling skips its exact-zero terms (commits `068d6b356`, `85823c793`)

Base `8ba1edd5d`. Two steps, each measured on its own first (single-cell probes,
bulk r32 w1 in 26.4 mode, BASE/BASE2/S on one 4-CPU-pinned VM): skipping terms that
are provably exactly +0.0 before the kernel/cone work gave S/BASE 0.985 against a
0.3 % noise band, and preparing each (x, z) column once for the density volume
(cumulative) gave 0.978 against 0.2 %. The kept form is both steps: the point
sampler tests the zero ranges first (none adaptation always; beard kinds outside
the kernel range; bury outside its cone on any single axis; encapsulate likewise
with halved distances; junctions outside the kernel range), and the volume sampler
prepares each column once, keeping only the pieces that can reach it, in their
original order. The running sum starts at +0.0 and is never -0.0, so adding a
skipped +0.0 term could not change it; kept terms keep the original operations,
precision and order, with no reassociation or fused multiply-add. The original
loop stays in the tests as an oracle and is compared by float bits over the
jar-oracle cases, randomized layouts, prepared columns, and every point of the
affected boxes of real seed-0 village, ancient city and trial chambers starts.

Final A/B (3 blocks, arms rotated, BASE2 is the noise band), CPU ms/chunk medians
over blocks, ratios paired per block:

| cell | BASE | S/BASE | noise band | RSS S/BASE |
|---|---:|---:|---:|---:|
| bulk r32 w1 26.4 | 13.93 [13.90-14.05] | 0.980 [0.980-0.983] | 0.9 % | 1.002 |
| bulk r32 w4 26.4 | 19.56 [19.50-19.75] | 0.975 [0.968-0.985] | 0.9 % | 1.001 |
| view r32 26.4 | 17.01 [16.91-17.28] | 0.981 [0.981-0.982] | 0.5 % | 1.003 |
| bulk r32 w1 26.3 | 14.21 [14.10-14.30] | 0.973 [0.973-0.983] | 0.6 % | 1.002 |

Every cell beats its band in the same direction in every block (about -0.26 ms/chunk
in bulk w1 26.4), wall follows, and peak RSS stays within 0.3 %. Decompressed chunk
payloads by position are identical to BASE in the single-worker cells (4,225 chunks,
both versions, every block); the four-worker cell differs between the duplicate
base runs themselves, and live view chunks carry per-run state either way. FULL
counts are 4,225 (bulk) and 4,489 on disk / 3,725 received (view) in every arm.

## 2026-12-20 - Writer buffer: join-burst capacity released after the burst

Base `8ba1edd5d`, one step in `crates/plank-net`: the per-connection writer buffer starts at
64 KiB and doubles while a join burst of chunk packets passes the 256 KiB soft limit, ending at
512 KiB; the clear after each flush kept that capacity for the whole session. After a flush
that fits the initial 64 KiB the buffer now shrinks back to it, while a flush that used more
keeps its capacity, so the burst itself never reallocates and copies the same space back.
Bytes written, their order and the flush points are unchanged (pinned by a unit test that
drives a 512 KiB burst through the writer and compares the whole output stream). Arms BASE
(base), BASE2 (base again, the noise band) and S (the change); seed 1234567890, server pinned
to 4 CPUs, three blocks on separate fresh 6-vCPU cloud VMs rotating the arm order, footprint
cells at 0/10/50 idle bots (26.4), 50 idle bots (26.3) and explore-10 (26.4).

RSS at the bots window, MiB, medians of three blocks; band = largest |BASE2/BASE - 1|:

| cell | BASE | band | S/BASE |
|---|---:|---:|---:|
| 0 bots (existing world) | 54.9 | 2.7 % | 1.008 [0.988-1.041] |
| 10 idle bots (26.4) | 250.1 | 1.4 % | 0.989 [0.987-0.989] |
| 50 idle bots (26.4) | 299.9 | 9.5 % | 1.004 [0.943-1.028] |
| 50 idle bots (26.3) | 295.0 | 4.6 % | 0.919 [0.910-0.978] |
| explore-10 (26.4) | 366.4 | 0.5 % | 1.001 [0.998-1.005] |

CPU and wall stay within their bands: join wall at 50 bots 1.000 (26.4, band 3.3 %) and 0.985
(26.3, band 3.1 %), join CPU 0.995 and 0.999 (bands 0.8 % and 0.5 %), bots-window CPU 1.006
(26.4, band 5.1 %) and 0.959 (26.3, band 1.4 %, better), mean MSPT 0.992 and 0.956. The 26.3
50-bot cell is the proof: its RSS falls in every block (ratios 0.919/0.978/0.910) beyond the
4.6 % band. The 26.4 50-bot cell stays inside its 9.5 % band - the expected saving (50 x
512 KiB, about 25 MiB or 8.5 %) is smaller than that band - so it is reported as
inconclusive, not as a win. Kept: no CPU or wall regression beyond a band, and the RSS saving
is proven in the 26.3 cell.
## 2026-12-20 - Density volume scratch buffers: rejected after confirmation

Three steps on the density interpolation and noise sampling core, measured on base
`714231981` and then confirmed on the merged head `8ba1edd5d`. Step 1: the volume
combinators, slices, splines, interpolation corners and cache cells took a fresh
buffer per call; a per-context pool preferring an already correctly sized buffer
(and cache cells reusing their stored buffer) was to replace the allocations, with
the same per-element operations in the same order. Step 2 (loop restructure: slice
iteration, stride-based corner reads, slice scatters) regressed every cell by
1.4-1.9 % on top of step 1 in the first measurement, beyond every band and in the
same direction in every block, and was dropped. Step 3 (a vectorisable perlin loop
split into constant-gradient runs) was neutral on top of step 2 and was dropped
with it. Exactness was pinned before and after by reference-loop oracles and
captured full-volume bit hashes for every noise setting in both versions (the
pinning tests stay, and pass in release builds too); no golden was regenerated.
A first version of step 1 also regressed (any pooled buffer resized per take, plus
a stack buffer for the per-Y noise inputs: about +1-2 % in bulk and view) and was
revised before the confirmation measurement below.

First measurement (base `714231981`): seed 1234567, server pinned to 4 CPUs, three
blocks per cell with rotated arm order, on a 6-vCPU cloud VM. Primary metric:
server user+sys CPU per unique chunk. The revised step 1 measured S1/BASE
0.994 [0.994-0.999] in bulk r32 w1 (band 0.5 %), 0.989 [0.987-0.995] in bulk r32
w4 (band 1.0 %), 0.996 [0.994-1.002] in view (band 0.4 %) and 1.000 [0.991-1.013]
in the nether cell (band 0.9 %): a marginal win in the two bulk cells only, just
beyond their bands, no regression beyond band elsewhere, RSS at most +0.3 %.

Confirmation (merged head `8ba1edd5d`, same protocol, arms BASE / BASE2 / S in
26.4 and BASE263 / BASE2632 / S263 in 26.3): CPU ms/chunk, paired ratios
(median [min-max] over blocks):

| cell | BASE | BASE2/BASE (noise) | S/BASE |
|---|---:|---:|---:|
| bulk r32 w1 (26.4) | 13.98 | 1.001 [1.000-1.001], band 0.1 % | 1.003 [1.000-1.014] |
| bulk r32 w4 (26.4) | 19.57 | 1.001 [1.000-1.004], band 0.4 % | 1.000 [0.999-1.004] |
| bulk r32 w1 (26.3) | 14.19 | 0.997 [0.997-1.000], band 0.3 % | 0.997 [0.995-1.002] |

The keep rule for the confirmation (beyond the band in both 26.4 cells, and 26.3
not worse than its band) is not met: bulk w1 is a small regression and bulk w4 is
neutral, so the scratch pool was dropped (reverted; the pinning tests stay).
Peak RSS in the confirmation: bulk w1 BASE 400 MiB, S 401 (1.003, band 0.2 %);
bulk w4 BASE 531, S 544 (1.024 [0.998-1.025], band 2.1 %); 26.3 BASE 373, S 374
(1.002, band 0.5 %). Region files: 40.4 MiB in every 26.4 arm and 36.3 MiB in
26.3.

Payload identity: the sha256 of every chunk's decompressed region payload, by
position (region tree only), is identical across all arms and blocks in the
deterministic bulk w1 cells of both measurement rounds (combined hashes
2d6d7d8a... in 26.4 and 39ec404b... in 26.3, 4,225 chunks in every run); in the
first measurement the nether cell was likewise identical across arms
(20a78829..., 1,089 chunks). In bulk w4 the payloads already differ between
duplicate-base runs of the identical binary, so whole-chunk identity is not
measurable there; chunk counts are identical (4,225 FULL; view, measured in the
first round only, 3,725 received and 4,489 FULL).

## 2026-12-20 - Aquifer substance: early-out hoist and candidate walk measured, not kept

Base `8ba1edd5d`. Two exact within-chunk variants of the aquifer path in the
density fill: (A) answering the skip-above and lava early-outs from the
settings' global fluid before borrowing the aquifer grid (about 59,600 of
68,955 gated blocks per chunk leave through those early-outs), plus ranking
the four nearest cells in one walk instead of two passes; and (B) the hoist
alone (the fused walk charges its extra branches to the 68 % of searches that
never need the third/fourth cells). Arms BASE (base), BASE2 (base again, the
noise band) and S, cells 26.4 bulk r32 w1, 26.4 bulk r32 w4, cold view r32
and 26.3 bulk r32 w1, server pinned to 4 CPUs on a 6-vCPU cloud VM, three
rotated blocks for B (A was dropped after one block). Primary metric: server
user+sys CPU per chunk.

| variant B (hoist only), 3 blocks | BASE ms/ch | BASE2/BASE band | S/BASE |
|---|---:|---:|---:|
| bulk r32 w1 (26.4) | 14.00 | 0.7 % | 0.997 [0.995-1.000] |
| bulk r32 w4 (26.4) | 19.53 | 1.5 % | 1.002 [0.992-1.005] |
| view r32 (26.4) | 17.07 | 0.1 % | 0.999 [0.999-1.002] |
| bulk r32 w1 (26.3) | 14.18 | 0.2 % | 1.003 [1.000-1.003] |

Variant A's single block read bulk w1 1.001 (band 0.2 %), w4 1.002 (0.4 %),
view 1.003 (0.9 %) and 26.3 bulk 1.006 (0.1 %). No variant beats its band in
a 26.4 cell, and B is 0.3 % slower in 26.3 bulk, beyond that cell's band, so
both are dropped and the code is the base code. Peak RSS medians stayed
within 0.2 % of BASE in every cell. Decompressed chunk payloads in the
single-worker bulk cells (4,225 chunks, both versions, every block) are
identical to BASE for BASE2 and S; the four-worker and view cells are not
run-to-run deterministic even between the two base arms.

The audit behind the variant choice: a cell's fluid status is not a pure
function of seed, settings, version and cell position in the current call
path. No beardifier node is reachable from the six aquifer fields (barrier,
floodedness, spread and lava are plain noises; exclusion and the preliminary
surface level reach only erosion/continents/ridges/offset/factor/shift
caches), but those cache nodes are served from the chunk's own sampler
caches, whose volume-buffered values can differ from fresh point values, so
which chunk computes a shared border cell can change its status at a
boundary. Cross-chunk reuse of cell statuses was therefore not attempted.
Probe counts per chunk (bulk r32 fill, seed 1234567): 68,955 gated substance
calls, 9,355 searches, 2,952 second-pass rankings, 17,394 status calls, and
only 40 computed cell statuses (31.7 outside the chunk footprint, 8.4
inside) out of 315 grid cells.
| bulk r32 w1 (26.4) | 13.94 | 1.002 [0.998-1.003], band 0.3 % | 1.000 [0.999-1.002] |
| bulk r32 w4 (26.4) | 19.58 | 1.000 [0.997-1.002], band 0.3 % | 0.995 [0.994-1.005] |
| view r32 default (26.4) | 17.00 | 1.002 [0.999-1.002], band 0.2 % | 0.998 [0.998-1.000] |
| bulk r32 w1 (26.3) | 14.13 | 1.002 [1.000-1.003], band 0.3 % | 1.006 [1.001-1.010] |
| bulk r16 w1 nether (26.4) | 7.11 | 0.998 [0.958-1.000], band 4.2 % | 0.990 [0.962-1.004] |

No 26.4 cell beats its band in every block (bulk w4's median is beyond its band
but one block regresses), and the 26.3 bulk cell is 0.6 % slower in every block,
beyond its band, so the candidate is dropped and the code is the base code again.
Single-block smokes of each step said the same within their bands (buffer reuse:
bulk w1 0.998, w4 0.991; candidate work: 1.002; covered spans and match reuse:
1.000; deferred writes: 0.995 - all on bulk r32 w1 26.4 in their own blocks).
Decompressed chunk payloads (chunk region tree, by position) were identical to
BASE in the single-worker cells in every block (4,225 chunks per mode, 1,089
nether), as they were for BASE2; the four-worker and view cells differ run to run
for the base binary itself. Peak RSS medians stayed within their bands
(S/BASE 0.999-1.001). The profiling ceiling for ore placement (about 1.06 ms per
chunk inclusive in the profiling build) is mostly per-write section and palette
work and shared feature plumbing in the release build, which these forms do not
reach.

## 2026-12-20 - Palette last-value cache for single block writes (rejected)

`PalettedContainer::set` remembered the last `(global id, palette index)` it resolved, so a
run of writes of one state cost one palette search instead of one per block; palette order,
growth points, storage width and return values stayed unchanged and every palette change
cleared the cache. Arms BASE (`8ba1edd`), BASE2 (BASE again, the noise band) and S, four
cells on a 6-vCPU cloud VM with the server pinned to 4 CPUs: 26.4 bulk r32 w1, 26.4 bulk
r32 w4, cold view r32 and 26.3 bulk r32 w1, three rotated blocks, seed 1234567. Primary
metric: server user+sys CPU per unique chunk. Chunk payloads were identical to BASE in the
single-worker cells (4,225 chunks each, both versions, every block).

CPU ms/chunk, medians over blocks:

| cell | BASE | BASE2/BASE noise band | S/BASE |
|---|---:|---:|---:|
| bulk r32 w1 (26.4) | 13.96 | 0.6 % | 0.993 [0.992-1.001] |
| bulk r32 w4 (26.4) | 19.52 | 0.8 % | 0.996 [0.996-1.000] |
| view r32 (26.4) | 16.94 | 0.5 % | 0.997 [0.993-0.998] |
| bulk r32 w1 (26.3) | 14.15 | 0.1 % | 0.997 [0.994-1.006] |

The cache moves 26.4 CPU by 0.3-0.7 % at the median, but only the 26.4 bulk w1 cell is
narrowly beyond its band and one block there is neutral; peak RSS rises 0.4-0.8 % (8 bytes
per paletted container, beyond its band). Not kept: no clear CPU win beyond the noise band,
and without one the RSS rule forbids the rise.
## 2026-12-20 - 26.4 biome upscale neighbourhood resolution: measured, not kept

Base `168b0ea73` (the foundation head plus the End once-per-fill sampling). The
candidate resolved the 3x3 neighbourhood once per upscale (own cells from the chunk
the biomes fill just filled, neighbours from the cell cache or one fill each) and
indexed those arrays directly, instead of asking `stored_noise_biome` per margin
cell (3,528 calls per overworld chunk, 2,376 per End chunk: lock, hash probe and
Arc clone each time). Two forms were measured, each in three blocks on a 6-vCPU
cloud VM (server pinned to 4 CPUs, seed 1234567, rotated arm order, cold builds):
a per-cell closure over the resolved arrays, then a column-by-column grid fill.
A measurement-only counter run sized the old path: 1.11 cache-miss fills per
upscale in bulk r32 w1, 1.06 in the End outer cell, 9 and 4 own-chunk refills in
the windows, one clear-all in bulk whose refill burst is a few fills, so the
eviction policy was not in scope. Concurrent duplicate fills under several
workers were unchanged by the batching. CPU ms/chunk, paired S/BASE medians
[range] with the BASE2/BASE noise band; End from the pregeneration tick window:

| cell | round 1 (closure) | round 2 (column fill) |
|---|---|---|
| bulk r32 w1 (26.4) | 0.993 [0.992-0.996], band 0.8 % | 0.995 [0.994-1.000], band 0.6 % |
| bulk r32 w4 (26.4) | 0.993 [0.991-1.002], band 1.0 % | 0.995 [0.992-0.997], band 1.2 % |
| view r32 (26.4) | 0.996 [0.995-0.999], band 0.4 % | 0.995 [0.993-0.996], band 0.3 % |
| bulk r32 w1 (26.3, control) | 1.001 [0.999-1.003], band 0.6 % | 1.002 [1.001-1.007], band 0.5 % |
| End outer r16 w1 (26.4) | 0.990 [0.987-0.990], band 1.0 % | 0.987 [0.980-0.990], band 1.3 % |

Absolute medians in round 2: bulk w1 14.03 to 13.95 ms/chunk, view 17.21 to
17.12, End outer 2.764 to 2.718 (tick granularity 0.3 %). Peak RSS was unchanged
(bulk w1 400 MiB in both arms). Every run produced the full square and the
decompressed chunk payloads by position were identical to the base in the
single-worker cells, so the candidate was exact; it was dropped because the
saving (about 0.07 ms/chunk against a 0.59 ms/chunk ceiling for the whole
stored-noise mechanism, most of which is the remaining neighbour fills) is not
beyond the noise band in the bulk cells or the End, and only in the view cell
by 0.2 points. The per-cell path is unchanged. A pinning test comparing whole
chunks against the per-cell lookup over cached, uncached and reverse-order
neighbourhoods, in both versions, was kept.

## 2026-12-22 — Villagers outside the activation range (`mobs_bench`)

A villager outside the activation range now ticks its brain in the inactive tick, as
Paper's does. `mobs_bench` has two scenarios for it: 200 adult villagers on the 200 × 200
floor, inside the range (25 players) and outside it (one player 100 blocks beyond the edge);
200 warm-up ticks, 400 timed. Release build, one thread, two cloud machines of the same
type, the old code first built with the new scenarios.

| Scenario | Mean | Median | p90 | Max |
|---|---|---|---|---|
| `villagers_200_outside`, before | 1.35 ms | 1.24 ms | 1.83 ms | 3.50 ms |
| `villagers_200_outside`, after | 0.99 ms | 0.92 ms | 1.40 ms | 2.11 ms |
| `villagers_200_near`, before | 2.18 ms | 2.05 ms | 2.79 ms | 4.78 ms |
| `villagers_200_near`, after | 2.11 ms | 1.99 ms | 2.70 ms | 4.03 ms |
| `wander_2000`, before (machine control) | 20.93 ms | 20.68 ms | 22.61 ms | 24.43 ms |
| `wander_2000`, after (machine control) | 17.95 ms | 17.68 ms | 19.48 ms | 21.78 ms |

A thinking villager outside the range costs about 5 µs per tick here, against about 11 µs
inside it. The machine of the "before" run was about 15 % slower on the unchanged scenarios,
so the drop from 1.35 to 0.99 ms is smaller than it looks and is not a claim of a speed-up.
By reading (not measured), the old code was not cheap outside the range because its
temporarily active ticks moved the villager, and a moving entity is then active for 100
ticks.

## 2026-12-22 - 26.4 biome upscale shortcut for one-biome sections

In the 26.4 biomes step about 61 % of the sections have one biome in all 216
corner cells, and 74 % of the corner groups inside the other sections do. A
count run put the ceiling at 0.18 ms/chunk (bulk) and 0.19 (view). Such a
section is now stored as a single-value container without writing and scanning
4096 values, corner jitters are hashed only for mixed groups and their per-axis
squares are computed once per group. Three blocks on a 6-vCPU cloud VM (server
pinned to 4 CPUs, seed 1234567, rotated arm order, cold builds, a duplicate
baseline). CPU ms/chunk, paired candidate/base medians [range] with the
duplicate-baseline noise band (the largest deviation of a pair):

| cell | candidate / base | noise band | median ms/chunk, base to candidate |
|---|---|---|---|
| bulk r32 w1 (26.4) | 0.980 [0.978-0.984] | 0.7 % | 12.75 to 12.50 |
| bulk r32 w4 (26.4) | 0.985 [0.983-0.996] | 1.6 % | 18.39 to 18.25 |
| view r32 (26.4) | 0.986 [0.983-0.986] | 0.3 % | 16.58 to 16.35 |
| bulk r32 w1 (26.3, control) | 1.005 [1.001-1.008] | 0.2 % | 12.76 to 12.83 |

The gains of the one-worker bulk cell and of the view cell are beyond their
noise bands. The 1.5 % of the four-worker bulk cell lies inside its own band of
1.6 % and does not count as a measured gain.

The 26.3 control, which does not run the changed code, was slower than its band
in all three blocks. It was measured once more on its own, with a rule fixed
beforehand: keep if the median candidate/base of the new pairs is at most
+0.3 % and within the band, the band being the median duplicate-baseline
deviation or 0.3 %, whichever is larger. Two fresh VMs, four rotated rounds
each, every server binary written anew in one step after the builds: median
+0.15 % [-0.17 to +0.92] over 8 pairs, median duplicate-baseline deviation
0.26 %. The change was kept.

Peak RSS did not rise beyond its band in any cell, and the decompressed chunk
payloads by position were identical to the base in every one-worker run of both
measurements. A test compares the upscale with a plain block-by-block reference
over hand-made and random cell grids.

## 2026-12-22 - Stronghold ring positions stored between starts (kept)

A restart searched the 128 ring positions again. They are now stored in the cache
folder and read on the ring thread. Three blocks on separate 6-vCPU cloud VMs
(server pinned to 4 CPUs, seed 1234567890, rotated arm order, cold builds), arms
BASE, BASE again, the change with a stored file and without one; 26.3 / 26.4,
medians, change with a file against BASE:

| measure | BASE | stored file | noise (BASE/BASE) |
|---|---|---|---|
| CPU, saved world, no players, 30 s past start | 3.62 / 3.52 s | 0.40 / 0.30 s | 0.9 / 0.8 % |
| first new chunk, joining at Done | 1.85 / 1.94 s | 1.27 / 1.29 s | 3.9 / 2.5 % |
| first new chunk, joining 15 s later | 1.24 / 1.25 s | 1.25 / 1.27 s | 2.2 / 5.9 % |
| existing chunks, joining at Done: first chunk | 0.42 / 0.41 s | 0.29 / 0.30 s | 4.0 / 1.4 % |
| the same join, longest tick | 126 / 82 ms | 57 / 38 ms | 12 / 17 % |
| the same join, ticks over 50 ms | 8 / 8 | 4 / 0 | |
| idle RSS, saved world | 58.0 / 58.3 MB | 58.0 / 58.1 MB | 0.7 / 0.8 % |
| first `/locate` of a stronghold | 23.6 / 23.8 ms | 23.1 / 23.0 ms | 1.3 / 2.7 % |

Without a file every figure above is within noise of BASE. Time to `Done` did not
get worse.

A first version also started a second background thread on a new world, to store
the positions at once. With it the session peak of a new 26.4 world with 10 bots
was 320 MB or more in 7 of 8 runs; without it in 2 of 5, and in 2 of 11 for the
two BASE copies, so the thread was removed. In the job with five runs per arm the
mean peak was 317.7 MB for BASE, 323.0 MB with the thread and 317.5 MB without
it, with single runs of the adopted code from 306.8 to 323.6 MB: these runs did
not show that the peak stays within 1 % of BASE, nor that it does not, and did not
measure heap in use and free heap (both settled on 2026-12-23, below). The bot sessions lasted 80 s, which ends before
the first autosave. A new world writes the file during its setup, on the startup
thread (the spawn search needs the rings).

## 2026-12-23 - Fresh start: conversion worker memory and the second biome table removed

Base `bf971188b`. After the two fresh-start changes above, a server that had just created
its world held more memory for the whole session (10 minutes measured): with 10 idle bots
joining that same process the session peak was 5 to 14 % higher than with both changes
off. The earlier session measurements restarted the server before the bots joined, which
hid it. Live heap bytes were the same in every arm: all of it was freed memory the
allocator kept, 31 to 38 MiB of it in the arenas of the finished template conversion
threads and 3 to 4 MiB a hole in the main heap, left by a second copy of the biome
parameter tables that the ring prefetch built and freed.

Two forms were measured against NOF12 (the base with both changes off), on a 6-vCPU cloud
VM, server pinned to 4 CPUs (the only size measured): fresh world, 10 bots on the same
process, held until about 410 s after the join so that the first autosave of the joined
chunks and players (6000 ticks, where the peak rises by about 4 MiB) is inside the window.
Six paired sessions per mode and form; median paired change [range]. The limit is +1.0 %
session peak. S and S2 were measured in different jobs, each against its own NOF12 pairs,
so the two columns of a mode are not a paired comparison of S with S2.

| | S 26.3 | S 26.4 | S2 26.3 | S2 26.4 |
|---|---:|---:|---:|---:|
| session peak vs NOF12 | +0.92 % [+0.44..+1.61] | +1.36 % [+0.01..+1.99] | +0.20 % [-0.31..+1.36] | -0.32 % [-2.29..+0.50] |
| RSS at Done vs NOF12 | +1.9 % | +3.4 % | +0.8 % | +0.6 % |
| wall to Done vs NOF12 | -23.3 % | -24.2 % | -22.4 % | -24.3 % |
| CPU to Done vs NOF12 | -16.7 % | -16.7 % | -16.5 % | -17.2 % |

S converts the templates on the calling thread (the worker pool is gone) and fails in
26.4. S2 is S plus one set of biome tables shared between the prefetch and the generator,
and passes in both modes on this base; it is what was kept (on the merged base it does not:
last entry of this date). S2 reaches Done in 2.5 s in 26.3 and 2.2 s
in 26.4, against 3.2 and 2.9 s for NOF12, about what the parallel form did in an earlier
job (2.4 and 2.1 s). A second copy of the NOF12 binary read up to 1.2 % above the first in
the session peak, about 1 MiB of it file-backed memory that came with how the copy was
written; the compared binaries were written the same way and had equal file-backed memory.
The template table, the template cache files, ring positions and biomes are unchanged.

Not changed here: what a restart of a saved world costs. The ring search there ran
in the background of every start until the ring positions were stored (the entry of
2026-12-22 above).

Chunk generation is unchanged: bulk pregeneration of 4225 chunks with one worker, base
against S2, four rotated rounds, cold builds: CPU per chunk +0.08 % in 26.3 (12.69 and
12.71 ms) and -0.27 % in 26.4 (12.71 and 12.68 ms), with identical decompressed chunk
payloads in every round of both modes. Resident memory at the end of those runs was 6 to 8
% lower with S2.

## 2026-12-23 - Fresh start: no second generator for the placeholder spawn height

Creating a noise world built a biome source, a generator and the terrain of one chunk for
a placeholder spawn height that the spawn search then replaced. The world is now created
with the official noise spawn height, 64. Fresh start without players, a 6-vCPU cloud VM,
4 server CPUs, cold builds, eight rotated rounds; medians, paired against the base, with
noise from a duplicate base:

| | 26.3 base | 26.3 change | 26.4 base | 26.4 change |
|---|---:|---:|---:|---:|
| CPU to Done | 4.37 s | -1.14 % (noise 0.23 %) | 4.31 s | -0.81 % (noise 0.35 %) |
| wall to Done | 2.15 s | +0.35 % (noise 0.47 %) | 2.07 s | -0.08 % (noise 0.28 %) |
| RSS at Done | 96.7 MiB | -2.09 % (noise 0.12 %) | 97.6 MiB | -1.55 % (noise 0.32 %) |
| RSS 8 s later | 98.9 MiB | -2.33 % (noise 0.12 %) | 99.8 MiB | -1.68 % (noise 0.30 %) |

The gain is CPU and memory; the wall time does not change. Every finished start stores the
same spawn as before.

Stored chunks were compared between the base and the final code, with one pregeneration
thread (the server on 2 CPUs) and pregeneration radius 16, normal terrain of seed
1234567890 and amplified terrain of seed -777, in 26.3 and 26.4: all 1089 chunk records
of each of the four worlds are the same bytes, by position, with the two play-time fields
zeroed. A second copy of the base gave the same. With several pregeneration threads the
chunks already vary from run to run.

A new world is stored as not initialised until the spawn search's result is saved, so a
first start killed before that searches again on the next start and gets the same spawn.

## 2026-12-23 - Stored ring positions on top of the fresh-start changes

The new-world session peak that the entry of 2026-12-22 left open, measured again
with the two fresh-start changes above in the base: a 6-vCPU cloud VM, server
pinned to 4 CPUs, new world, 10 bots on the process that created it, held until
about 410 s after the join (past the first autosave). Base, the same binary again
and the base with the stored ring positions, paired within one round and VM, five
pairs per mode. Median paired session peak of the change against the base: +0.02 %
in 26.3 [-0.83..+0.42], -0.03 % in 26.4 [-0.32..+1.31]; the two copies of the base
differed by up to 0.96 %. Heap in use and free but held heap were the same in both.

Stored chunks are the same bytes with and without the file: one pregeneration and
one generation thread, pregeneration radius 32 and 256 chunks around a stronghold
loaded after a restart, in 26.3 and 26.4, the two play-time fields zeroed.

## 2026-12-23 - The fresh-start changes on the merged base

The three entries above were measured on their own bases. After the world data moved
to being read from the server jar at first start, the same forms were measured again
on the base with that change (two faster-creation forms on: ring prefetch and
parallel template conversion) against the assembled head, 6-vCPU cloud VMs, server
pinned to 4 CPUs, cold builds, empty template cache for every new world. Do not
expect the 30 MiB of the older base here: the base itself holds far less.

New world, RSS at `Done`, 6 starts per arm, medians; "off" is the head with the ring
prefetch, the background ring start and the parallel conversion all switched off:

| | 26.3 | 26.4 |
|---|---:|---:|
| base | 101.3 MiB | 105.5 MiB |
| head | 95.3 MiB | 95.7 MiB |
| off | 92.6 MiB | 92.0 MiB |

The head takes about two thirds of the extra memory away. Heap in use is the same
with the changes on and off; the head holds 2.4 to 2.5 MiB more freed memory.

Session peak past the first autosave (new world, 10 bots on the process that created
it, about 410 s after the join), head against "off", four pairs per version, medians:
+4.1 MiB (+1.6 %) in 26.3 and +3.0 MiB (+1.1 %) in 26.4; single pairs from +1.2 to
+10.8 MiB. The limit of 1 % that held on the older base is not met here.

Against the base, two runs per arm with 10 bots for 90 s (before the first
autosave): peak 270.3 to 266.3 MiB in 26.3 and 281.4 to 274.3 MiB in 26.4; time to
`Done` 2.68 to 2.71 s and 2.34 to 2.41 s (1 to 3 % longer, the one-thread
conversion). Restart of a saved world without players, three runs per arm, CPU 15 s
after `Done`: 3.67 to 0.46 s and 3.59 to 0.38 s (the stored ring positions).

## 2026-12-26 - v1.0.0 against the head of 2026-12-22

The last measurement before the release: `d0e35eabd` against `bf971188b`, the head of
2026-12-22, and at the end the frozen `c551883cd`, whose program is the released one, against
`d0e35eabd`. 6-vCPU cloud VMs,
server pinned to 4 CPUs, cold release builds. Every comparison is made inside one VM, in
rotated order, with the older build run twice; three blocks, medians over the blocks with the
lowest and the highest in brackets. "Noise" is the largest difference between the two runs of
the older build. The 26.4 columns compare 26.4 with 26.4.1, so a part of a difference there can
come from the game update.

Chunk generation, CPU per chunk:

| | change | noise |
|---|---:|---:|
| 26.3, pregeneration, 1 worker | +0.4 % [+0.4..+0.5] | 0.4 % |
| 26.4, pregeneration, 1 worker | -1.9 % [-2.1..-1.5] | 0.2 % |
| 26.4, pregeneration, 4 workers | -1.6 % [-2.8..+0.3] | 1.8 % |
| 26.4, a player loads a new area | -0.7 % [-1.2..+0.3] | 1.0 % |

All 4,225 stored 26.3 chunks are the same with both builds, in every block.

Memory and start without players:

| | 26.3 | 26.4 |
|---|---:|---:|
| saved world, idle | 57.5 to 62.5 MiB | 57.8 to 63.0 MiB |
| new world, idle | +2.4 MiB (+3.2 %) | +1.4 MiB (+1.8 %) |
| start of a saved world | +0.09 s | +0.10 s |
| start of a new world | +0.13 s | +0.11 s |

Most of the memory of a saved world came with the game data that is now read from the server
jar instead of being part of the program. Against a build with only those changes the rest is
+0.65 MiB [+0.60..+1.69] in 26.3 and +0.28 MiB [-0.50..+0.62] in 26.4, with a noise of up to
1.8 %; the heap did not grow.

New world, 10 bots that join the process that created it about 400 s after its start and stay
for about 260 s. The peak is that of the whole session; the server CPU is measured over the last
200 s of it, after 60 s for the join to settle:

| | 26.3 | 26.4 |
|---|---:|---:|
| session peak | 309.1 to 276.1 MiB (-10.4 %) | 315.5 to 283.5 MiB (-10.3 %) |
| time to `Done` | 2.42 to 2.70 s | 2.17 to 2.39 s |
| all 10 bots joined after | 1.80 to 2.38 s | 1.82 to 2.43 s |
| server CPU, bots standing | +4.8 % [+3.5..+8.2] | +5.5 % [+1.5..+13.9] |

The longer join and the CPU of standing bots are above the noise (up to 3.7 % and 2.1 %) and
not traced yet.

Network, 26.3 mode, 25 bots and about 2,200 mobs, against `2feea332`, the last build that
served one version only: the network threads use 1.61 times the CPU [1.51..1.67] (noise 5.7 %),
the whole server 1.17 times [1.14..1.19] per tick. Both keep 20 ticks per second. This is the
price of serving both versions from one canonical engine plus the behaviour added since.

100 villagers that sit in minecarts and boats in one-block cells with a workstation each, 100
beds, 4 bots near, 26.3, average tick over three times of day: mobs in vehicles plan paths
since `f17341e03`, so these villagers now find their workstations, and the tick rose from between
3.4 and 3.6 ms to between 5.1 and 5.4 ms (three blocks). The path searches were 0.5 % of it. A lookup of the
villager's entity type by name, for every neighbour in the workstation check, was 20 %. Looked
up once per check (`d0b564081`), the tick fell from between 4.9 and 5.1 ms to between 4.0 and
4.2 ms, 17 % less (two blocks).

`c551883cd` against `d0e35eabd`: saved world idle -0.19 MiB [-0.24..+0.77] in 26.3 and
-0.03 MiB [-0.85..+0.14] in 26.4, start times within 0.01 s (three blocks), average tick with
2,200 mobs -0.5 % (two blocks, noise 1.6 %): no change.

## 2026-12-29 - v1.0.0 against Paper, vanilla and Calcite

The published v1.0.0 Linux program against Paper 26.3 build 278 and 26.4.1 build 94 (beta), the
official servers, and Calcite 26.3-beta-3.3 and 26.4.1-beta-2 (the public downloads of
`tinuxongit/calcite`).

**Two servers are called Calcite.** The one in this section is `tinuxongit/calcite`, written in Rust. It
is not the Calcite of calcitemc.com (`ellipog/calcite`, written in Calx), which was not measured here.

Method:

- Cloud machines with 6 virtual CPUs (AMD EPYC 9J14, 3 cores) and 16 GB. The server is pinned to CPUs
  0-1 (the "2 CPUs" rows) or 0-3 ("4 CPUs"), the test client to CPUs 4-5.
- Four blocks. In a block one machine measures all four servers one after another, and the order
  changes from block to block, so every server is measured first, second, third and last. The ratio is
  taken inside each block. Cells are the median of the four blocks [lowest–highest].
- Java servers run with a 2 GiB heap (`-Xms2G -Xmx2G`), 6 GiB with Aikar's flags in the chunk test,
  where Paper's chunk rate limits are off. Much of their memory is that heap, which they reserve at
  the start; it is not all in use.
- The whitelist is off on every server. Nothing else was tuned.
- Tick times are what each server reports about itself (`/tick query`). CPU, memory and seconds are
  measured from outside.

What the numbers say:

- **Calcite is ahead of Plank in most tests.** With 2,200 mobs its average tick takes about half of
  Plank's or less, and it uses about half of the CPU. In 26.4.1 it makes chunks 2.1 to 3.1 times faster
  and needs less memory with players. In 26.3 the chunk test is close (Plank is 8 % faster at radius
  32, Calcite 21 to 25 % faster at radius 16) and Plank needs less memory.
- **Against Paper with 2,200 mobs** Plank uses about 30 to 40 % less CPU for each tick and a fifth of
  the memory. Its average tick is 8 % shorter in 26.3 with 2 CPUs, and longer in the other three cases:
  10 % in 26.3 with 4 CPUs, 17 % and 23 % in 26.4.1 with 2 and 4 CPUs. Paper spreads work over more
  threads.
- Plank makes the chunks around the spawn 1.7 to 3.1 times as fast as Paper, starts faster, and is
  nearly idle without players. With 50 idle players Paper's average tick is 3 to 29 % shorter.
- **The crop farm is Plank's weakest load:** its tick takes about twice as long as on Paper and Calcite,
  and is close to vanilla's.

Limits: MSPT below 1 ms is near the resolution of the measurement. In one block (26.4.1, 2 CPUs) 48 of
the 50 players were still connected to Plank at the end. An exploration test was started and left out:
its players begin to walk before the chunks around them have arrived, so a faster server does part of
the work before the measurement starts.

**Correction of 2026-12-13:** the crop farm figures of that round (0.2 ms for Plank) are not valid. That
test keeps its chunks loaded without a player near them, and Plank did not run random ticks there
until the fix of 2026-12-20, so the farm was not growing.

### 2,200 mobs, 10 players

| Mode | CPUs | Measure | Plank | Paper | vanilla | Calcite | Plank ÷ Paper / vanilla / Calcite |
|---|---:|---|---:|---:|---:|---:|---|
| 26.4.1 | 2 | tick mean, ms | 39.1 [38.6–41.2] | 34.1 [32.8–35.2] | 44.2 [42.9–45.5] | 17.0 [16.4–18.0] | 1.17 / 0.90 / 2.30 |
| 26.4.1 | 2 | tick p95, ms | 46.3 [45.1–49.0] | 47.5 [45.9–51.6] | 64.4 [63.0–65.6] | 23.0 [21.9–23.7] | 0.99 / 0.73 / 2.06 |
| 26.4.1 | 2 | tick p99, ms | 53.4 [51.0–56.2] | 67.1 [64.1–74.8] | 86.0 [82.2–91.9] | 27.4 [26.2–27.9] | 0.82 / 0.62 / 2.01 |
| 26.4.1 | 2 | TPS | 20.0 [20.0–20.0] | 19.9 [19.8–19.9] | 16.3 [15.6–16.9] | 20.0 [20.0–20.0] | 1.01 / 1.22 / 1.00 |
| 26.4.1 | 2 | CPU per tick, ms | 44.9 [44.3–47.0] | 63.8 [62.2–64.7] | 98.7 [97.6–103.5] | 20.6 [20.0–21.8] | 0.71 / 0.45 / 2.17 |
| 26.4.1 | 2 | peak memory, MiB | 524 [512–526] | 2,448 [2,445–2,451] | 2,228 [2,168–2,254] | 253 [252–255] | 0.21 / 0.24 / 2.07 |
| 26.4.1 | 4 | tick mean, ms | 38.6 [38.6–41.3] | 32.0 [31.2–32.5] | 38.9 [38.0–40.8] | 16.8 [16.5–17.8] | 1.23 / 1.01 / 2.31 |
| 26.4.1 | 4 | tick p95, ms | 45.2 [44.5–48.3] | 41.1 [40.7–41.7] | 50.9 [49.6–52.5] | 22.6 [22.1–24.0] | 1.09 / 0.90 / 2.00 |
| 26.4.1 | 4 | tick p99, ms | 50.4 [48.6–52.6] | 47.8 [47.3–50.2] | 63.7 [63.2–67.6] | 26.8 [25.9–28.1] | 1.03 / 0.79 / 1.88 |
| 26.4.1 | 4 | TPS | 20.0 [20.0–20.0] | 20.0 [20.0–20.0] | 19.6 [18.4–19.9] | 20.0 [20.0–20.0] | 1.00 / 1.02 / 1.00 |
| 26.4.1 | 4 | CPU per tick, ms | 44.1 [44.0–46.9] | 62.4 [61.2–65.8] | 89.0 [87.4–95.3] | 20.2 [19.9–21.4] | 0.71 / 0.50 / 2.19 |
| 26.4.1 | 4 | peak memory, MiB | 544 [535–554] | 2,542 [2,536–2,551] | 2,263 [2,251–2,311] | 252 [251–253] | 0.21 / 0.24 / 2.16 |
| 26.3 | 2 | tick mean, ms | 38.5 [37.8–39.9] | 42.3 [41.2–43.0] | 47.2 [46.6–48.3] | 19.8 [19.4–21.2] | 0.92 / 0.82 / 1.94 |
| 26.3 | 2 | tick p95, ms | 44.9 [43.3–46.3] | 59.5 [52.7–64.5] | 65.0 [64.2–65.6] | 25.8 [25.3–27.0] | 0.76 / 0.69 / 1.72 |
| 26.3 | 2 | tick p99, ms | 50.4 [49.1–51.4] | 78.5 [72.6–83.1] | 79.6 [77.1–81.1] | 29.6 [28.8–30.9] | 0.64 / 0.63 / 1.69 |
| 26.3 | 2 | TPS | 20.0 [20.0–20.0] | 19.8 [19.6–19.9] | 16.0 [15.3–16.2] | 20.0 [20.0–20.0] | 1.01 / 1.25 / 1.00 |
| 26.3 | 2 | CPU per tick, ms | 45.4 [44.4–47.0] | 73.0 [70.2–76.3] | 103.2 [102.1–105.6] | 25.1 [24.5–27.0] | 0.63 / 0.44 / 1.80 |
| 26.3 | 2 | peak memory, MiB | 477 [477–478] | 2,393 [2,383–2,450] | 2,052 [2,041–2,065] | 651 [642–665] | 0.20 / 0.23 / 0.73 |
| 26.3 | 4 | tick mean, ms | 37.8 [35.8–40.3] | 34.4 [32.9–36.5] | 41.9 [40.0–49.9] | 19.9 [19.3–20.3] | 1.10 / 0.89 / 1.91 |
| 26.3 | 4 | tick p95, ms | 44.2 [41.0–47.2] | 43.0 [40.8–44.4] | 52.9 [51.0–80.2] | 25.8 [25.0–26.2] | 1.03 / 0.81 / 1.73 |
| 26.3 | 4 | tick p99, ms | 48.3 [45.1–51.2] | 50.4 [49.1–54.5] | 68.4 [62.5–112.0] | 29.6 [29.0–30.2] | 0.94 / 0.71 / 1.65 |
| 26.3 | 4 | TPS | 20.0 [20.0–20.0] | 20.0 [20.0–20.0] | 18.7 [15.6–19.7] | 20.0 [20.0–20.0] | 1.00 / 1.07 / 1.00 |
| 26.3 | 4 | CPU per tick, ms | 44.4 [42.3–49.5] | 71.0 [67.8–85.3] | 94.4 [89.8–125.8] | 25.6 [24.8–27.7] | 0.62 / 0.47 / 1.75 |
| 26.3 | 4 | peak memory, MiB | 482 [481–483] | 2,511 [2,503–2,523] | 2,118 [2,108–2,189] | 665 [660–669] | 0.19 / 0.23 / 0.72 |

### Chunks around the spawn, one player, fresh world

| Mode | CPUs | Measure | Plank | Paper | vanilla | Calcite | Plank ÷ Paper / vanilla / Calcite |
|---|---:|---|---:|---:|---:|---:|---|
| 26.4.1 | 2 | radius 16, seconds | 18.7 [18.6–18.8] | 37.8 [37.6–38.6] | 46.1 [45.1–47.3] | 6.0 [5.9–6.0] | 0.49 / 0.40 / 3.13 |
| 26.4.1 | 2 | radius 16, chunks/s | 62.6 [62.1–62.8] | 27.9 [27.4–28.1] | 22.9 [22.3–23.4] | 177.4 [176.1–178.8] | 2.24 / 2.74 / 0.35 |
| 26.4.1 | 2 | radius 16, CPU seconds | 28.9 [28.8–29.0] | 76.7 [76.2–78.5] | 93.7 [90.3–95.5] | 20.4 [20.4–20.5] | 0.38 / 0.31 / 1.41 |
| 26.4.1 | 2 | radius 32, seconds | 45.1 [44.9–45.5] | 77.1 [76.5–77.8] | 114.6 [113.7–116.3] | 18.0 [18.0–18.3] | 0.59 / 0.39 / 2.50 |
| 26.4.1 | 2 | radius 32, chunks/s | 82.5 [81.9–83.0] | 48.3 [47.9–48.7] | 32.5 [32.0–32.8] | 206.9 [204.1–207.5] | 1.71 / 2.54 / 0.40 |
| 26.4.1 | 2 | radius 32, CPU seconds | 62.5 [62.0–63.5] | 132.7 [131.8–133.9] | 188.2 [184.2–193.0] | 34.2 [34.1–34.8] | 0.47 / 0.33 / 1.82 |
| 26.4.1 | 4 | radius 16, seconds | 9.9 [9.8–10.0] | 27.4 [27.0–27.8] | 22.3 [22.1–22.6] | 3.6 [3.6–3.7] | 0.36 / 0.44 / 2.76 |
| 26.4.1 | 4 | radius 16, chunks/s | 118.0 [116.8–118.9] | 38.6 [38.0–39.1] | 47.4 [46.7–47.8] | 295.1 [289.4–297.5] | 3.06 / 2.50 / 0.40 |
| 26.4.1 | 4 | radius 16, CPU seconds | 34.3 [34.2–34.5] | 68.8 [68.0–71.4] | 100.1 [96.7–100.8] | 26.4 [26.2–26.6] | 0.50 / 0.34 / 1.30 |
| 26.4.1 | 4 | radius 32, seconds | 22.6 [22.6–22.8] | 61.1 [60.5–62.0] | 56.0 [55.9–56.2] | 10.7 [10.6–10.7] | 0.37 / 0.40 / 2.13 |
| 26.4.1 | 4 | radius 32, chunks/s | 164.6 [163.4–165.0] | 60.9 [60.1–61.6] | 66.5 [66.3–66.6] | 349.7 [348.0–353.0] | 2.70 / 2.48 / 0.47 |
| 26.4.1 | 4 | radius 32, CPU seconds | 61.0 [60.7–61.8] | 115.2 [112.4–116.9] | 194.5 [191.7–197.3] | 32.6 [32.5–32.9] | 0.53 / 0.31 / 1.87 |
| 26.3 | 2 | radius 16, seconds | 19.4 [19.3–19.4] | 42.3 [41.9–42.8] | 50.2 [49.7–53.4] | 16.0 [15.9–16.6] | 0.46 / 0.39 / 1.21 |
| 26.3 | 2 | radius 16, chunks/s | 60.4 [60.2–60.5] | 27.6 [27.3–27.9] | 21.0 [19.8–21.3] | 66.1 [63.9–66.6] | 2.19 / 2.86 / 0.91 |
| 26.3 | 2 | radius 16, CPU seconds | 29.7 [29.6–30.0] | 83.5 [81.3–85.1] | 98.7 [97.2–104.9] | 28.0 [27.8–28.1] | 0.36 / 0.30 / 1.06 |
| 26.3 | 2 | radius 32, seconds | 46.3 [46.2–47.0] | 81.9 [81.3–83.0] | 126.0 [124.0–127.0] | 50.4 [50.3–50.8] | 0.56 / 0.37 / 0.92 |
| 26.3 | 2 | radius 32, chunks/s | 80.5 [79.3–80.7] | 45.5 [44.9–45.8] | 29.6 [29.3–30.0] | 73.9 [73.3–74.1] | 1.77 / 2.70 / 1.09 |
| 26.3 | 2 | radius 32, CPU seconds | 63.7 [63.4–64.5] | 137.7 [135.7–140.1] | 200.2 [195.1–203.3] | 70.5 [69.8–71.5] | 0.46 / 0.32 / 0.91 |
| 26.3 | 4 | radius 16, seconds | 10.3 [10.2–10.3] | 30.8 [30.5–31.0] | 24.7 [24.2–25.2] | 8.3 [8.1–8.3] | 0.33 / 0.42 / 1.25 |
| 26.3 | 4 | radius 16, chunks/s | 114.0 [113.3–114.5] | 37.9 [37.7–38.3] | 42.8 [42.0–43.6] | 128.1 [127.2–130.3] | 3.00 / 2.66 / 0.89 |
| 26.3 | 4 | radius 16, CPU seconds | 35.1 [35.1–35.3] | 73.3 [71.7–74.8] | 104.3 [103.3–106.9] | 39.5 [39.2–39.8] | 0.48 / 0.34 / 0.89 |
| 26.3 | 4 | radius 32, seconds | 23.3 [23.2–23.3] | 66.7 [65.8–67.0] | 62.5 [61.6–63.8] | 25.3 [25.0–25.6] | 0.35 / 0.37 / 0.92 |
| 26.3 | 4 | radius 32, chunks/s | 160.2 [159.7–160.2] | 55.8 [55.6–56.6] | 59.6 [58.4–60.4] | 147.4 [145.8–149.3] | 2.87 / 2.68 / 1.09 |
| 26.3 | 4 | radius 32, CPU seconds | 62.0 [61.8–62.2] | 122.4 [118.9–125.3] | 207.8 [203.9–212.5] | 78.7 [78.3–79.1] | 0.51 / 0.30 / 0.79 |

### Start, idle, and 50 idle players

| Mode | CPUs | Measure | Plank | Paper | vanilla | Calcite | Plank ÷ Paper / vanilla / Calcite |
|---|---:|---|---:|---:|---:|---:|---|
| 26.4.1 | 2 | start with a new world, s | 2.9 [2.9–2.9] | 15.4 [15.1–15.8] | 13.8 [13.6–13.9] | 0.7 [0.7–0.7] | 0.19 / 0.21 / 4.28 |
| 26.4.1 | 2 | start with an existing world, s | 0.4 [0.4–0.4] | 11.4 [11.2–11.5] | 9.6 [9.6–10.3] | 0.2 [0.2–0.2] | 0.03 / 0.04 / 1.90 |
| 26.4.1 | 2 | idle memory, MiB | 63 [62–63] | 1,677 [1,594–1,946] | 1,181 [1,173–1,189] | 58 [57–58] | 0.04 / 0.05 / 1.09 |
| 26.4.1 | 2 | idle CPU, % of a core | 0.10 [0.07–0.10] | 1.53 [1.50–1.89] | 0.62 [0.47–0.80] | 0.07 [0.07–0.07] | 0.06 / 0.17 / 1.50 |
| 26.4.1 | 2 | 50 players, tick mean, ms | 6.4 [6.1–7.2] | 5.4 [5.0–6.6] | 7.4 [7.0–8.7] | 3.1 [2.9–3.8] | 1.18 / 0.87 / 2.01 |
| 26.4.1 | 2 | 50 players, CPU, % of a core | 16.3 [15.8–18.4] | 24.0 [23.2–27.7] | 32.2 [29.4–36.6] | 9.3 [8.8–10.9] | 0.67 / 0.51 / 1.73 |
| 26.4.1 | 2 | 50 players, memory, MiB | 298 [295–327] | 2,489 [2,407–2,500] | 1,948 [1,940–1,981] | 131 [130–131] | 0.12 / 0.15 / 2.28 |
| 26.4.1 | 4 | start with a new world, s | 1.9 [1.8–1.9] | 11.6 [11.2–15.0] | 9.1 [9.0–9.6] | 0.5 [0.4–0.5] | 0.16 / 0.20 / 4.15 |
| 26.4.1 | 4 | start with an existing world, s | 0.4 [0.4–0.4] | 8.4 [8.2–8.5] | 6.9 [6.6–7.1] | 0.2 [0.2–0.2] | 0.05 / 0.06 / 1.90 |
| 26.4.1 | 4 | idle memory, MiB | 63 [62–63] | 1,816 [1,759–1,843] | 1,234 [1,199–1,240] | 58 [58–58] | 0.03 / 0.05 / 1.08 |
| 26.4.1 | 4 | idle CPU, % of a core | 0.08 [0.07–0.10] | 1.76 [1.46–1.86] | 0.52 [0.50–0.53] | 0.07 [0.03–0.07] | 0.05 / 0.16 / 1.25 |
| 26.4.1 | 4 | 50 players, tick mean, ms | 6.9 [6.1–7.3] | 5.4 [4.8–5.5] | 7.2 [6.8–7.5] | 3.2 [2.7–3.3] | 1.29 / 0.96 / 2.21 |
| 26.4.1 | 4 | 50 players, CPU, % of a core | 18.5 [16.2–18.8] | 24.7 [22.4–27.2] | 36.0 [31.6–36.7] | 9.7 [8.2–9.7] | 0.73 / 0.51 / 1.93 |
| 26.4.1 | 4 | 50 players, memory, MiB | 296 [287–303] | 2,532 [2,527–2,656] | 2,082 [2,037–2,181] | 130 [130–131] | 0.11 / 0.14 / 2.27 |
| 26.3 | 2 | start with a new world, s | 3.0 [3.0–3.0] | 15.9 [15.6–16.0] | 13.9 [13.7–14.7] | 1.0 [1.0–1.0] | 0.19 / 0.22 / 2.90 |
| 26.3 | 2 | start with an existing world, s | 0.5 [0.5–0.5] | 11.3 [11.2–11.6] | 9.6 [9.3–9.8] | 0.2 [0.2–0.2] | 0.04 / 0.05 / 2.66 |
| 26.3 | 2 | idle memory, MiB | 62 [62–62] | 1,926 [1,880–2,007] | 1,139 [1,124–1,143] | 120 [114–124] | 0.03 / 0.05 / 0.52 |
| 26.3 | 2 | idle CPU, % of a core | 0.07 [0.07–0.10] | 1.48 [1.43–1.60] | 0.60 [0.53–0.67] | 0.07 [0.07–0.10] | 0.05 / 0.13 / 1.00 |
| 26.3 | 2 | 50 players, tick mean, ms | 6.5 [6.4–6.9] | 6.2 [6.1–6.9] | 9.1 [8.6–9.5] | 4.7 [4.5–5.0] | 1.03 / 0.73 / 1.37 |
| 26.3 | 2 | 50 players, CPU, % of a core | 17.0 [16.5–17.7] | 26.2 [24.9–28.6] | 35.9 [33.7–36.3] | 13.2 [12.9–14.2] | 0.65 / 0.49 / 1.26 |
| 26.3 | 2 | 50 players, memory, MiB | 275 [268–291] | 2,405 [2,396–2,413] | 1,927 [1,891–1,953] | 546 [541–549] | 0.11 / 0.14 / 0.51 |
| 26.3 | 4 | start with a new world, s | 2.0 [1.9–2.0] | 11.7 [11.5–13.4] | 9.1 [9.0–9.2] | 0.6 [0.6–0.6] | 0.17 / 0.22 / 3.36 |
| 26.3 | 4 | start with an existing world, s | 0.5 [0.5–0.5] | 8.2 [8.0–8.3] | 6.6 [6.6–6.8] | 0.2 [0.1–0.2] | 0.06 / 0.07 / 2.99 |
| 26.3 | 4 | idle memory, MiB | 62 [62–62] | 2,070 [2,054–2,078] | 1,212 [1,175–1,223] | 129 [122–130] | 0.03 / 0.05 / 0.48 |
| 26.3 | 4 | idle CPU, % of a core | 0.08 [0.07–0.10] | 1.56 [1.56–1.60] | 0.50 [0.43–0.63] | 0.07 [0.07–0.10] | 0.05 / 0.16 / 1.00 |
| 26.3 | 4 | 50 players, tick mean, ms | 6.3 [6.1–6.7] | 5.0 [4.9–5.5] | 7.0 [6.8–7.4] | 4.6 [4.3–4.9] | 1.24 / 0.90 / 1.39 |
| 26.3 | 4 | 50 players, CPU, % of a core | 16.8 [16.3–17.7] | 24.7 [22.9–25.4] | 34.3 [32.8–36.0] | 12.8 [12.2–13.7] | 0.70 / 0.50 / 1.32 |
| 26.3 | 4 | 50 players, memory, MiB | 279 [278–280] | 2,518 [2,511–2,523] | 2,033 [2,025–2,041] | 578 [572–585] | 0.11 / 0.14 / 0.48 |

### Redstone, farm and TNT loads

| Mode | CPUs | Measure | Plank | Paper | vanilla | Calcite | Plank ÷ Paper / vanilla / Calcite |
|---|---:|---|---:|---:|---:|---:|---|
| 26.4.1 | 2 | hoppers ×16, tick mean, ms | 0.35 [0.33–0.43] | 0.60 [0.53–0.73] | 0.57 [0.50–0.67] | 0.10 [0.10–0.10] | 0.59 / 0.64 / 3.50 |
| 26.4.1 | 2 | hoppers ×16, tick p99, ms | 4.7 [4.5–5.1] | 3.4 [2.8–4.4] | 3.8 [2.9–4.4] | 0.2 [0.2–0.3] | 1.36 / 1.22 / 19.57 |
| 26.4.1 | 2 | hoppers ×16, CPU, % of a core | 1.1 [1.1–1.3] | 9.4 [9.0–10.6] | 8.3 [7.8–9.7] | 0.4 [0.4–0.5] | 0.12 / 0.14 / 2.71 |
| 26.4.1 | 2 | observers ×16, tick mean, ms | 0.60 [0.60–0.62] | 0.55 [0.50–0.62] | 0.54 [0.50–0.67] | 0.10 [0.10–0.10] | 1.09 / 1.12 / 6.00 |
| 26.4.1 | 2 | observers ×16, tick p99, ms | 1.5 [1.5–1.8] | 3.8 [3.4–4.4] | 3.3 [3.0–3.4] | 0.2 [0.2–0.2] | 0.40 / 0.48 / 7.19 |
| 26.4.1 | 2 | observers ×16, CPU, % of a core | 1.7 [1.7–1.9] | 10.9 [10.6–13.2] | 9.1 [8.9–10.1] | 0.5 [0.5–0.5] | 0.16 / 0.19 / 3.16 |
| 26.4.1 | 2 | piston doors ×8, tick mean, ms | 0.20 [0.20–0.20] | 0.80 [0.80–1.00] | 0.70 [0.60–0.80] | 0.00 [0.00–0.00] | 0.25 / 0.29 / n/a |
| 26.4.1 | 2 | piston doors ×8, tick p99, ms | 1.5 [1.5–1.5] | 29.8 [23.9–32.6] | 18.5 [17.7–21.0] | 0.4 [0.4–0.5] | 0.05 / 0.08 / 3.75 |
| 26.4.1 | 2 | piston doors ×8, CPU, % of a core | 1.0 [0.5–1.5] | 21.1 [19.0–23.1] | 17.0 [16.7–21.3] | 0.2 [0.0–0.9] | 0.05 / 0.06 / 1.87 |
| 26.4.1 | 2 | crop farm ×4, tick mean, ms | 47.22 [47.15–47.23] | 20.42 [20.22–21.38] | 43.48 [41.85–43.83] | 23.41 [23.32–23.70] | 2.31 / 1.09 / 2.02 |
| 26.4.1 | 2 | crop farm ×4, tick p99, ms | 48.1 [47.9–48.5] | 50.7 [47.4–54.6] | 61.1 [55.5–62.6] | 24.2 [23.8–25.3] | 0.95 / 0.79 / 2.00 |
| 26.4.1 | 2 | crop farm ×4, CPU, % of a core | 94.7 [94.6–94.8] | 47.8 [47.1–53.7] | 95.8 [93.7–97.3] | 46.9 [46.6–47.5] | 1.98 / 0.99 / 2.02 |
| 26.4.1 | 2 | TNT 12×12, tick mean, ms | 1.25 [1.20–1.25] | 3.17 [3.05–3.50] | 5.55 [5.25–5.80] | 1.10 [1.10–1.10] | 0.39 / 0.22 / 1.14 |
| 26.4.1 | 2 | TNT 12×12, tick p99, ms | 85.2 [83.9–87.6] | 188.5 [151.1–200.0] | 379.6 [354.4–408.3] | 95.9 [95.5–96.2] | 0.45 / 0.22 / 0.89 |
| 26.4.1 | 2 | TNT 12×12, CPU, % of a core | 2.9 [2.8–3.0] | 27.9 [26.4–35.6] | 33.6 [30.7–35.7] | 2.4 [2.4–2.4] | 0.10 / 0.09 / 1.17 |
| 26.3 | 2 | hoppers ×16, tick mean, ms | 0.33 [0.33–0.33] | 0.60 [0.57–0.67] | 0.55 [0.53–0.60] | 0.10 [0.10–0.10] | 0.56 / 0.61 / 3.33 |
| 26.3 | 2 | hoppers ×16, tick p99, ms | 4.4 [4.4–5.0] | 3.2 [2.7–3.6] | 3.0 [2.4–3.3] | 0.3 [0.3–0.3] | 1.37 / 1.55 / 16.56 |
| 26.3 | 2 | hoppers ×16, CPU, % of a core | 1.1 [1.1–1.2] | 7.6 [7.1–8.0] | 7.1 [6.9–10.8] | 0.3 [0.3–0.4] | 0.15 / 0.16 / 3.47 |
| 26.3 | 2 | observers ×16, tick mean, ms | 0.60 [0.60–0.60] | 0.55 [0.55–0.60] | 0.54 [0.52–0.60] | 0.10 [0.10–0.10] | 1.09 / 1.12 / 6.00 |
| 26.3 | 2 | observers ×16, tick p99, ms | 1.5 [1.5–1.6] | 4.3 [3.3–4.7] | 3.0 [2.5–3.6] | 0.2 [0.2–0.2] | 0.35 / 0.51 / 6.56 |
| 26.3 | 2 | observers ×16, CPU, % of a core | 1.7 [1.6–1.8] | 9.6 [9.2–10.4] | 8.1 [8.0–8.5] | 0.5 [0.4–0.5] | 0.18 / 0.21 / 3.66 |
| 26.3 | 2 | piston doors ×8, tick mean, ms | 0.20 [0.20–0.20] | 0.70 [0.60–0.80] | 0.75 [0.60–0.80] | 0.00 [0.00–0.00] | 0.29 / 0.27 / n/a |
| 26.3 | 2 | piston doors ×8, tick p99, ms | 1.4 [1.4–1.5] | 20.8 [16.9–27.4] | 21.4 [15.4–24.7] | 0.4 [0.4–0.4] | 0.07 / 0.07 / 3.50 |
| 26.3 | 2 | piston doors ×8, CPU, % of a core | 1.3 [1.0–1.5] | 16.0 [15.0–19.5] | 16.5 [14.0–18.0] | 0.2 [0.0–0.5] | 0.07 / 0.07 / 2.67 |
| 26.3 | 2 | crop farm ×4, tick mean, ms | 48.13 [48.08–49.07] | 23.57 [23.37–24.47] | 45.14 [44.60–45.52] | 22.93 [22.83–22.97] | 2.04 / 1.07 / 2.10 |
| 26.3 | 2 | crop farm ×4, tick p99, ms | 49.2 [49.1–50.0] | 58.6 [54.7–65.7] | 58.4 [54.9–62.0] | 24.5 [23.5–25.1] | 0.85 / 0.84 / 2.02 |
| 26.3 | 2 | crop farm ×4, CPU, % of a core | 96.7 [96.4–98.4] | 55.8 [52.7–58.1] | 100.0 [99.0–101.6] | 45.9 [45.7–46.0] | 1.75 / 0.97 / 2.10 |
| 26.3 | 2 | TNT 12×12, tick mean, ms | 1.20 [1.15–1.35] | 2.88 [2.75–3.30] | 5.65 [5.55–6.20] | 1.05 [1.05–1.05] | 0.41 / 0.20 / 1.14 |
| 26.3 | 2 | TNT 12×12, tick p99, ms | 86.0 [82.2–90.1] | 170.5 [161.0–186.3] | 409.2 [383.3–418.9] | 91.3 [91.2–91.8] | 0.51 / 0.21 / 0.94 |
| 26.3 | 2 | TNT 12×12, CPU, % of a core | 2.8 [2.8–3.1] | 26.5 [22.7–37.5] | 33.1 [32.5–38.3] | 2.3 [2.2–2.3] | 0.11 / 0.08 / 1.25 |

## 2026-12-30 - Surface writes and the biome search tree

Seed 1234567, structures on, fresh normal world, 26.4.1, cold view join at radius 32, on a
6-vCPU cloud VM with the server on 2 or 4 logical CPUs. Three machines; on each, the base
twice and the new build, four passes in alternating order. CPU is the server's user plus
system time over the stream, median [min-max] of the three machines' ratios to the base. The
two base runs differ by at most 0.6 % (CPU), 0.3 % (time) and 0.2 % (peak memory).

| Cell | CPU | Time | Peak memory |
|---|---|---|---|
| 2 CPUs | -1.9 % [-2.0, -1.9] | -2.2 % [-2.5, -2.2] | +0.3 % [+0.1, +0.3] |
| 4 CPUs | -2.0 % [-2.4, -1.9] | -2.3 % [-2.5, -1.9] | -0.1 % [-0.4, +0.1] |

Kept, about half of the gain each in the earlier rounds:

- The climate search walks one flat node list instead of a tree of shared pointers, and the
  distance of a node is computed without a branch per axis. Visit order and the rule for
  ties are unchanged.
- The surface pass no longer writes the settings' default block over itself, which was
  most of its writes.

Measured and dropped:

- Jumping over the surface conditions whose answer is fixed for a column: 1.4 to 2.0 %
  slower on every machine.
- Looking up rule noises and random factories once, and reading a block's biome only when a
  condition asks: 0.1 to 0.5 % each, inside the difference between the two base runs.
- Taking each neighbour's noise biomes from the shared cache once per upscale instead of
  once per cell: no change.

Exactness: generated chunks of 40 cases (six seeds in the overworld, nether and end, large
biomes and amplified, 26.3 and 26.4, 625 chunks each, structures on) are equal to the base's
in blocks, biomes, heightmaps, structures, block entities, entities and scheduled ticks.

## 2026-12-30 - Memory of the speed changes built with a training profile (PGO)

Four programs: v1.0.0 (`dff61378e`), the same file under a second name (the noise), the head with
the speed changes (`781c2d4fd`) and that head built with a training profile. 26.4.1, server on 2
CPUs of a 6-vCPU cloud VM, three VMs, four rounds of the four programs on each (every program once
in every position), 12 pairs from each VM for every comparison. Each pair is a program against
the mean of the two v1.0.0 runs of its round; median and 96 % sign interval.

| peak resident set | speed changes | with the profile | v1.0.0 against itself |
|---|---|---|---|
| 2,200 mobs, 25 bots, 60 s warm-up and 60 s measured (about 510 MiB) | +0.0 % [-1.1..+0.5] | -0.5 % [-2.4..+0.4] | -0.4 % [-1.0..+2.2] |
| the same, including the save at its end (about 545 MiB) | -1.7 % [-6.1..+0.0] | -0.4 % [-2.6..+0.3] | -0.5 % [-1.3..+1.9] |
| saved world, 45 s idle (about 63 MiB) | +0.6 % [+0.2..+0.9] | -4.6 % [-6.0..-4.3] | -0.1 % [-0.3..+0.4] |

With the profile the program file is smaller (150 MB against 167 MB), and its resident pages of
the file are 4.4 MiB fewer under the mobs and 3.1 MiB fewer idle. The anonymous memory (heap and
mappings) is +1.6 MiB [-6.9..+6.3] under the mobs and +0.2 MiB idle against v1.0.0, so under the
mobs the lower total comes from the file pages; for the anonymous memory alone the interval does
not exclude a rise of 1 % of the total.

The profiles of this measurement came from the script that the release option replaced; the gain
of speed of a profile made with `cargo xtask pgo-train` has not been measured.
