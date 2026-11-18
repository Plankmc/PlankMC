# Roadmap

Target version: **Minecraft Java 26.3** (protocol 777, data version 5023).

| Phase | Scope | Feasibility | Status |
|---|---|---|---|
| **P0** | Foundation: toolchain, workspace, lint/CI, data extraction + codegen, Paper reference, docs | Certain | ✅ Done |
| **M1** | Protocol core + handshake/status/ping, matching Paper | Certain | ✅ Done (differential test green) |
| **M2** | Join a flat world: offline login, configuration (known packs), play join, chunks, keep-alive | High | ✅ Done; checked with a real 26.3 client |
| **M3** | Worlds: Anvil load/save, chunk tickets, view-distance streaming, level.dat/playerdata | High | ✅ Done: Paper 26.3 worlds load and save (overworld), 473-chunk view, unload and autosave, player data, pregeneration of new worlds |
| **M4** | Multiplayer basics: entity tracking, movement checks (Paper thresholds), system chat, tab list | High | ✅ Done: players see each other (tracking, movement relay, pose, arm swings, locator bar), join/quit messages, tab list with latency, offline chat, Paper's arithmetic movement checks; two-player differential tests green |
| **M5** | Online mode and proxies: encryption, session auth, skins, Velocity/Bungee; signed chat | High (signed chat: Medium) | ✅ Done: online login against Mojang's session service (endpoint discovery, skins, user cache), Velocity modern and BungeeCord legacy forwarding, signed chat with sessions, chains and last-seen acknowledgements; differential tests against Paper with fake services green. Checked with a premium account on a real client |
| **M6** | Commands: Brigadier port, argument parsers, core vanilla commands, `/tick`, ops/whitelist/bans | High | ✅ Done: Brigadier port, 32 vanilla commands (admin, players and chat, world state, `/tick`), selectors and the other argument types, per-level command trees and suggestions, ops/whitelist/bans with login checks, console and RCON; differential tests against Paper |
| ★ **v0.1 "Lobby"** | Production-usable for hubs and minigames on pre-built worlds | — | |
| M7 | Interaction: break/place, block updates, inventories, containers, data components, recipes | Medium (large) | |
| M8 | Lighting engine (port Moonrise/Starlight ideas) | Medium-High | |
| **T1** | Test speed: warm and shared build caches, tests selected by changed crates, one test build run as shards on several nodes, reusable Paper containers (details below) | High | |
| M9 | Scheduled ticks, fluids, random ticks, redstone with exact update order | Medium | |
| ★ **v0.2 "Build/Creative"** | | — | |
| M10 | Entity physics: items, XP, projectiles, damage, combat | Medium | |
| M11 | Mobs: goals and brains, pathfinding, spawning | Low-Medium (compare statistically) | |
| M12 | Vanilla-seed noise worldgen and structures (until then: pregenerate on Paper) | Low-Medium | |
| ★ **v1.0 "Survival"** | | — | |
| M13 | `RegionizedDriver` (Folia semantics) | Medium | |
| M14 | Plugins: Folia-shaped `plank-api` over WASM (wasmtime component model), then a JVM/JNI bridge for the public Paper API | WASM: Medium. Bukkit bridge: Low (simple plugins only) | |
| Ongoing | Paper features: anti-xray, entity activation range, profiler, Paper config compatibility | Medium | |

M13 can move earlier (for example right after v0.1) because game state is already owned by the
loop and addressed by ids.

## T1: test speed

The suites now take longer than the code changes they check: every parallel work package
builds the workspace from cold in its own target directory, the Docker differentials start a
fresh Paper per test and run one container at a time, and one QA host runs everything. T1 runs
right after M7+M8 and aims to cut the time from a patch to a full green run.

- **Measure first.** Record build time, test run time and Docker time per suite (nextest's JUnit
  and timing output) as the baseline in `docs/benchmarks.md`.
- **Warm builds.** A shared compiler cache (sccache) on the QA hosts so per-package target
  directories stop compiling from cold, a faster linker (mold) on Linux, and a test profile
  with less debug info.
- **Run what changed.** `cargo xtask affected <base>` lists the crates a diff touches plus their
  reverse dependencies and prints the nextest filter; work packages run only that, the full
  suite runs once per batch.
- **Build once, run on many nodes.** `cargo nextest archive` builds the test binaries once; each
  node (the QA host, extra machines or CI runners, each with its own Docker daemon) runs a
  `--partition` of the archive. A small `xtask` command distributes the archive, starts the
  shards and merges the reports.
- **Cheaper Paper.** Reuse warmed Paper containers between tests (reset the world from a
  snapshot instead of starting a new server), split the slowest suites (`commands_differential`)
  into independent tests that shard well, and cap memory so more containers fit per node.
- **Done when** the full suite, Docker included, runs in a fraction of today's time on the same
  hardware and scales with the number of nodes.

## Known gaps after M6

Details and the Paper behaviour for each item are in [`known-differences.md`](known-differences.md).

- Commands cover lobby administration, players, chat and world state; commands that need
  inventories, entities, the scoreboard or datapacks come with those milestones, and signed
  command arguments are relayed unsigned.
- Online mode, proxies and signed chat work; the remaining differences (Java exception texts in
  kick reasons, BungeeCord hostnames, chat reports) are listed in the known differences.
- Overworld only: the nether and the end are neither loaded nor written, and players saved there
  join the overworld at the same coordinates.
- Only superflat terrain is generated. Noise worlds made by Paper are served from disk; chunks
  missing from them are sent empty and never saved, so pregenerate such worlds with Paper (M12).
  A new world is always superflat (`level-type` other than flat warns and falls back to flat).
- Flat worlds whose settings enable lakes, features or structures get layers and biome only.
- Worlds must be Minecraft 26.3 data (`DataVersion` 5016–5023): older worlds are refused with an
  instruction to open them once in Paper 26.3. Chunks and player files with other versions are
  kept untouched and not saved (the gate and the safety rules are in
  [ADR 0009](adr/0009-persistence-safety.md)).
- Light is Paper's saved light when it is trusted, otherwise simple light (M8).
- Entities and POI (`entities/`, `poi/`) are left untouched and stored mobs and items are not
  sent ([ADR 0010](adr/0010-entities-and-poi.md)); block entities are sent but not validated,
  and the 750-per-chunk overflow into separate packets is not ported.
- Weather, game rules, the world border and `InhabitedTime` are frozen; `forceload` chunks are not
  kept loaded (no commands yet).
- Pregeneration runs only when Plank creates a world, and an interrupted run does not resume.
- Join sequence is a subset of Paper's (no recipes, inventory, commands, advancements yet).
- Movement checks that need collision ("moved wrongly", clipping into blocks) and entity
  pushing wait for the physics milestone; chat is unsigned (offline mode) and has no spam throttle.
