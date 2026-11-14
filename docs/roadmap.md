# Roadmap

Target version: **Minecraft Java 26.3** (protocol 777, data version 5023).

| Phase | Scope | Feasibility | Status |
|---|---|---|---|
| **P0** | Foundation: toolchain, workspace, lint/CI, data extraction + codegen, Paper reference, docs | Certain | ✅ Done |
| **M1** | Protocol core + handshake/status/ping, matching Paper | Certain | ✅ Done (differential test green) |
| **M2** | Join a flat world: offline login, configuration (known packs), play join, chunks, keep-alive | High | ✅ Done in tests; manual check with a real client pending |
| M3 | Worlds: Anvil load/save, chunk tickets, view-distance streaming, level.dat/playerdata | High | Next |
| M4 | Multiplayer basics: entity tracking, movement checks (Paper thresholds), system chat, tab list | High | |
| M5 | Online mode and proxies: encryption, session auth, skins, Velocity/Bungee; signed chat | High (signed chat: Medium) | |
| M6 | Commands: Brigadier port, argument parsers, core vanilla commands, `/tick`, ops/whitelist/bans | High | |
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

## Known gaps after M2

- `online-mode=true` is refused with a clear message (encryption and session auth are M5).
- Only superflat terrain; `level-type` other than flat falls back to flat with a warning.
- No persistence: chunks are regenerated on demand and dropped when nobody can see them.
- Join sequence is a subset of Paper's (no recipes, inventory, commands, advancements yet);
  see [`known-differences.md`](known-differences.md).
- Movement is not validated yet (M4).
