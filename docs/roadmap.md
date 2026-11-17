# Roadmap

Target version: **Minecraft Java 26.3** (protocol 777, data version 5023).

| Phase | Scope | Feasibility | Status |
|---|---|---|---|
| **P0** | Foundation: toolchain, workspace, lint/CI, data extraction + codegen, Paper reference, docs | Certain | ✅ Done |
| **M1** | Protocol core + handshake/status/ping, matching Paper | Certain | ✅ Done (differential test green) |
| **M2** | Join a flat world: offline login, configuration (known packs), play join, chunks, keep-alive | High | ✅ Done in tests; manual check with a real client pending |
| **M3** | Worlds: Anvil load/save, chunk tickets, view-distance streaming, level.dat/playerdata | High | ✅ Done: Paper 26.3 worlds load and save (overworld), 473-chunk view, unload and autosave, player data, pregeneration of new worlds |
| **M4** | Multiplayer basics: entity tracking, movement checks (Paper thresholds), system chat, tab list | High | ✅ Done: players see each other (tracking, movement relay, pose, arm swings, locator bar), join/quit messages, tab list with latency, offline chat, Paper's arithmetic movement checks; two-player differential tests green |
| **M5** | Online mode and proxies: encryption, session auth, skins, Velocity/Bungee; signed chat | High (signed chat: Medium) | ✅ Done: online login against Mojang's session service (endpoint discovery, skins, user cache), Velocity modern and BungeeCord legacy forwarding, signed chat with sessions, chains and last-seen acknowledgements; differential tests against Paper with fake services green. Manual check with a premium account pending |
| **M6** | Commands: Brigadier port, argument parsers, core vanilla commands, `/tick`, ops/whitelist/bans | High | ✅ Done: Brigadier port, 32 vanilla commands (admin, players and chat, world state, `/tick`), selectors and the other argument types, per-level command trees and suggestions, ops/whitelist/bans with login checks, console and RCON; differential tests against Paper |
| ★ **v0.1 "Lobby"** | Production-usable for hubs and minigames on pre-built worlds | — | |
| M7 | Interaction: break/place, block updates, inventories, containers, data components, recipes | Medium (large) | |
| M8 | Lighting engine (port Moonrise/Starlight ideas) | Medium-High | |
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
