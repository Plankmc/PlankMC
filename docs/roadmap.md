# Roadmap

Target version: **Minecraft Java 26.3** (protocol 777, data version 5023).

**M11e — villagers, trades and raids:** implementation landed with persistent POIs,
villager brains and schedules, commerce, wandering traders, village spawners, curing and
the live raid chain ([ADR 0028](adr/0028-villagers-trades-and-raids.md)). The final
differential and world-lab close is pending; see [testing](testing.md#villagers-trades-and-raids-m11e).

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
| **M7** | Interaction: break/place, block updates, inventories, containers, data components, recipes | Medium (large) | ✅ Done: breaking with Paper's wall-clock timing and the vanilla block loot tables, placement with Paper's capture and replay for every tier-1 block family, signs, shape and neighbour updates in vanilla's order, all 122 data components (NBT, JSON, network and hash codecs), the player inventory and creative mode, storage containers, crafting and the recipe book with vanilla's unlocks, item entities saved with their chunks, `/give`, `/clear`, `/setblock`, `/fill`, `/recipe`; differential tests against Paper |
| **M8** | Lighting engine (port Moonrise/Starlight ideas) | Medium-High | ✅ Done: a port of Paper's Starlight engine; chunks lit when they load and sent once they and their neighbours are lit, Paper's trusted light kept with edge checks, incremental light after edits, `light_update` to border players; Paper's saved light reproduced byte for byte on the fixtures |
| **T1** | Test speed: warm and shared build caches, tests selected by changed crates, one test build run as shards on several nodes, reusable Paper containers (details below) | High | ✅ Done on one host: one test build for the gates and Docker (line-table debug info, two testkit test binaries), `cargo xtask affected`, cheaper Paper starts, filtered and concurrent settles, two Docker slots; the full suite with Docker and the world lab went from well over an hour to under 20 minutes (`docs/benchmarks.md`). Distributing shards to several nodes waits for a second machine |
| M9 | Scheduled ticks, fluids, random ticks, redstone with exact update order: the tick runner and chunk ticking levels, block events, random ticks (Paper's per-section model), water and lava with buckets, redstone components and pistons | Medium | ✅ Done: vanilla's scheduled block and fluid ticks with their saved lists and `plank.toml [ticks]` caps, Paper's ticking squares, block events, block-entity tickers and per-section random ticks; water and lava with waterlogging, conversions, bubble columns, Paper's sponge and buckets; vanilla redstone in Java's hash order (wire, torches, repeaters, comparators, observers, levers, buttons, lamps, copper bulbs, note blocks, bells, powered doors, trapdoors and gates, dispensers, droppers and the crafter) over one live block-entity store; pistons with Paper's changes; the `neighbor_updates` order oracle served to operators; tick, fluid and redstone differential tests against Paper stepped one tick at a time |
| ★ **v0.2 "Build/Creative"** | | — | |
| M9b | Blocks that grow and burn, and ticking block entities: crops and the other plants, grass, mycelium and nylium, leaf decay, fire, lava ignition and nether portals, ice and snow with precipitation, furnaces, smokers, blast furnaces, campfires, brewing stands, hoppers moving items with the composter, the daylight detector and rails; the blocks M9 left over (coral, budding amethyst, copper weathering, pointed dripstone, bone meal, jukeboxes, end gateways, shulker lids, lecterns, shelves); saplings grow into trees | Medium | ✅ Done: crops, plants, grass, leaves, ice and snow under precipitation, fire with portals and lava ignition, furnaces, campfires, brewing stands, hoppers and the composter, rails, the daylight detector and the M9 carry-overs with bone meal, on Paper's growth and hopper settings; growth, fire, rails, block-entity and carry-over differential suites against Paper (exact, converged and statistical) and seven world lab tick scenarios |
| M10 | Entities and the survival player: the entity store and index with Paper's activation range, `Entity.move` with block contact effects and fluids, item entities in full, experience orbs, falling blocks, primed TNT and explosions, entity redstone and blocks moving entities; attributes, the damage pipeline, all status effects, food and item use, death and respawn, melee combat with the enchantment effects, the player's movement physics; frames, paintings, armor stands, vehicles, end crystals and leash knots shown as stored | Medium | ✅ Done: items, orbs, falling blocks and TNT with Paper's activation range and saved with their chunks; the survival player (attributes, damage with armor, enchantments and every effect, food, death and respawn, melee combat, the server-side movement replay); entity, living and combat differential suites against Paper (exact, converged and statistical), three world lab entity scenarios, and a premium session on a real client |
| M10b | Projectiles (arrows, tridents, throwables, potions, fireballs, wind charges, fireworks), bows, crossbows and dispensers shooting, shields, the mace, spears | Medium | ✅ Done: every projectile family (arrows, tridents, throwables, potions and clouds, fireballs, wind charges, fireworks) with vanilla's flight steps replayed bit for bit against Paper's trajectories; bows, crossbows, tridents with Riptide and the instant throwers; dispensers shooting; shields, the mace and spears; elytra gliding; block reactions to projectiles; projectile, combat-addition and player-shot differential suites against Paper and a world lab projectile scenario |
| M11 | Mobs, in sub-milestones: M11a the AI core (goals, brains, sensors, memories), every pathfinding evaluator and six reference mobs; M11b natural spawning and despawning (with structure spawn overrides, jockeys and the generation-time mob details); M11c1 the other hostile mobs and lightning; M11c2 the ender dragon fight (the exit portal activating, gateways, the egg), the wither, the warden and sculk; M11d passive and tamable mobs, mounts and vehicles; M11e villagers and raids. The mobs that structures store are simulated as each kind lands | Low-Medium (exact where deterministic against the jar, statistical against Paper) | ✅ Done. M11a: done. The mob record with the detached AI, goal selectors, brains (memories, sensors, behaviors, activities), the four controls, sensing and targeting, every pathfinding evaluator and navigation with the path type cache, `travel` shared by players and mobs, the mob tick with Paper's activation range for mobs, Paper's death order with entity loot and experience, the breeding core, and six reference mobs (zombie, husk, skeleton, cow, chicken, armadillo) with `/summon`, spawn eggs, tracking and combat; entity UUIDs from the shared entity random ([ADR 0023](adr/0023-mobs-ai-and-pathfinding.md)). Checked against official-jar oracle digests (path types, paths, spawn data, `canUse`, single-mob traces), a seeded Paper in lockstep, structural Paper differentials and four world lab mob scenarios. M11b: done (integ/m11b bd938ab). Natural spawning by category with Paper's per-player caps and per-player nearby buckets, the exact pack loop checked against official-jar oracle digests, the creature pass of newly generated chunks, structure spawn overrides, hard and soft despawn ranges, `InhabitedTime` and local difficulty, normal and trial spawners, spawn eggs on spawners, in water and in dispensers, chicken and spider jockeys through a narrow mob-on-mob mount, and fifteen more mobs (creeper, spider, cave spider, enderman, slime, witch, pig, sheep, squid, glow squid, cod, salmon, pufferfish, tropical fish, bat) ([ADR 0024](adr/0024-natural-spawning-and-despawning.md)). Checked by `differential_spawning` against Paper, `spawning_e2e` with real players and five world lab `spawning` scenarios. M11c1: done (integ/m11c1 2ac04d5). The other hostile mobs and lightning: the zombie family (drowned, bogged, parched, zombie villager without cures, zombified piglin, giant), the stray and the wither skeleton, the nether's blaze, ghast, magma cube, strider, hoglin, zoglin, piglin and brute (the brain library's second half, bartering, the gold rule), guardians, the elder guardian, the shulker with its bullet, the silverfish and endermite, the phantom, the illagers (pillager, vindicator, evoker with fangs, vex, ravager, illusioner), the sulfur cube and the camel husk; neutral-mob anger and the zombie, skeleton, pig and piglin conversions; lightning (weather strikes, rods, Channeling, charged creepers, the skeleton horse trap's bolt) with a point-of-interest index for rods; mob-controlled vehicles; and Paper's phantom and pillager patrol spawners with time since rest ([ADR 0025](adr/0025-hostile-mobs-and-lightning.md)). Checked against official-jar oracle digests (mob data, spawn rules, traces, thunder, custom spawners, conversions, bartering), `differential_hostiles` and `differential_weather` against Paper, `hostiles_e2e` with a real player and the `nether`, `swamp_night` and `storm` world lab scenarios, with the spawning scenarios judging every simulated kind. The zombie nautilus slipped to M11d. M11c2: done (integ/m11c2 9fbec91). The bosses, the warden and sculk: a game event system with vibration listeners and the emission audit (61 events from the registry, the selector rules, wool occlusion), the boss bar seam and the ender dragon's eight-part hitboxes; the ender dragon with its eleven phases and 24-node flight graph, and the fight manager (spawn and adoption, boss bar, spike crystals, the five-stage respawn ritual, exit portal activation, the egg and the gateways); the wither (build pattern, charge, three heads, blue skulls, block breaking, nether star); the breeze (brain, wind charge, deflection); the creaking and its heart (freeze on gaze, resin, spawn); the sculk family (sensor, calibrated sensor, shrieker, catalyst, the spreader's cursors, experience); and the warden (brain, anger, vibration listener, sonic boom, dig and emerge, darkness, summoned by shriekers) ([ADR 0026](adr/0026-bosses-the-warden-and-sculk.md)). Checked against official-jar oracle digests (mob data, spawn rules, traces, and the vibration, sculk, warden anger and fight digests), `differential_bosses` and `differential_sculk` against Paper, `bosses_e2e` with a real player, and 15 world lab runs all EQUAL (the new `dragon_fight`, `deep_dark` and `wither_build` included). M11d: done. Passive animals, pets, mounts and vehicles, including breeding, ownership, live boats and minecarts, passengers, leashes and generated creature identities ([ADR 0027](adr/0027-passive-mobs-pets-mounts-and-vehicles.md)). Oracle fixtures cover species, breeding, vehicle motion, riding, leashes, hives and vehicle persistence, with `differential_pets`, `differential_mounts`, `differential_vehicles` (a 240-second cart loop against Paper), `differential_animals`, `pets_e2e`, `vehicles_e2e` and the `farm`, `pets` and `rails` world lab scenarios (`rails` keeps a known difference with a mob passenger). M11e: done. Villagers (professions, schedules, the brain's daily life, gossip and reputation, breeding, curing), trades and the merchant screen, points of interest with persistence, village sieges, the iron golem's village duties, wandering traders and their llamas, bad omen and raids with waves, the raid bar and `raids.dat`, and enchantment providers ([ADR 0028](adr/0028-villagers-trades-and-raids.md)). Checked against official-jar oracle digests, `differential_villages`, `differential_trades`, `differential_raids`, `villages_e2e` and the `village_day`, `trade_hall` and `raid` world lab scenarios (`raid` keeps a known difference in the bell rings before a raid) |
| M12 | Vanilla-seed noise worldgen and structures | Low-Medium | ✅ Done: the overworld's terrain, biomes, surfaces, carvers and biome decoration bit for bit from the world seed, with density sampled as a volume like vanilla's noise chunk (about twice as fast) and every overworld structure type (the five jigsaw village kinds, pillager outposts, ancient cities, trail ruins, trial chambers, abandoned camps, strongholds, both mineshafts, ocean monuments, woodland mansions, desert pyramids, jungle temples, swamp huts, igloos, shipwrecks, ocean ruins, overworld ruined portals, buried treasure) matching the 26.3 jar on seeds 0 and 1234567 for placement, starts, pieces, blocks and entities, plus the bit-exact beardifier; structure starts and references are stored in chunks, structure entities are stored and spawned, new normal worlds honour `generate-structures`; normal worlds are compared statistically against Paper in the world lab. The other level types: `amplified`, `large_biomes`, `single_biome_surface`, `debug_all_block_states` (with its runtime rules: no block ticks, no `setBlock`, the spawn, spectator mode and locked difficulty) and `flat_all_dimensions`; an unknown `level-type` falls back to `normal` with vanilla's warning. Vanilla's spawn search for new worlds. Flat levels generate structures, features and lakes, and flat worlds store `generate-structures` like vanilla. The nether and the end are loaded, ticked, generated (terrain, biomes, carvers and features exact against the 26.3 jar) and saved beside the overworld, with their structures (fortress, the four bastion kinds, nether fossils, nether ruined portals, end cities) and the end state without a dragon (gateways, the inactive exit portal, `ender_dragon_fight.dat`). Changing level: respawn rules, beds exploding, respawn anchors, cross-level `/tp`, a minimal `/execute` (`in`, `as`, `at`, `positioned`, `rotated`, `run`) and `/setworldspawn` in any level; nether portals, end portals and end gateways with portal search and creation, portal tickets that survive a restart, entities (ender pearls included) crossing, and the end credits. Startup pregenerates nothing by default (vanilla 26.3 has no spawn chunks) and holds a join until the spawn area exists. Fixes found on the way: evicted chunks that came back empty, unknown biomes that did not round-trip, and the swimming and crawling poses. The plugin hooks of [ADR 0022](adr/0022-plugin-hooks-and-events.md) and plugin channel routing are the foundation for M14 and M11. Differential suites against Paper cover the dimensions, the level types and swimming; normal worlds are compared statistically in the world lab. Left out: chest loot rolling, blending of old chunks, datapacks (worldgen registries are compiled in), the per-player spawn finder for new players, and the dragon fight and every mob detail (M11) |
| ★ **v1.0 "Survival"** | | — | ✅ Reached with M11 and M12: every vanilla system up to mobs, villages and raids, checked against Paper; open differences are listed in [known differences](known-differences.md) |
| M13 | `RegionizedDriver` (Folia semantics) | Medium | |
| M14 | Plugins: Folia-shaped `plank-api` over WASM (wasmtime component model), then a JVM/JNI bridge for the public Paper API | WASM: Medium. Bukkit bridge: Low (simple plugins only) | |
| M15 | Multi-version in one build: the server's game version is a configuration setting. Every supported version's data (registries, block states, items, entities, packets) is generated and compiled in, and content is flagged by the version that introduced it. Changing the version on an existing world is checked first: the console lists what would be lost or changed (blocks, items or entities the target version lacks, new generation next to old chunks) and waits for the operator to confirm, create a new world or cancel. Phases: world upgrades (the DataFixerUpper port), per-version data extraction and codegen, a protocol adapter per version (older clients on the current engine, the base of a built-in ViaVersion), content gating by version, the guarded downgrade with mapping or removal, then per-version behaviour where it matters | Medium (newest engine with gated content and translated protocol); Low for exact per-version behaviour across large format breaks (1.13 flattening, 1.18 height and terrain, 1.20.5 item components) | |
| Ongoing | Paper features: anti-xray, profiler, Paper config compatibility (entity activation range ported in M10) | Medium | |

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

**Result (2026-11-19).** On the same QA host the full batch (policy gates, one cold test build,
the workspace tests, all 29 Docker suites and the world lab set) takes about 18 minutes (22 with
the world lab's own Docker tests) instead of well over an hour; numbers in [`benchmarks.md`](benchmarks.md#t1-results-2026-11-19).
Measurement showed that the time was not in compiling but in linking huge debug binaries on a
swapping host and in fixed quiet windows that periodic packets kept open, so sccache and mold
were dropped and the settles were fixed instead. Not built yet: the `xtask` command that sends
the archive to several nodes and merges their reports (`cargo nextest archive` and
`--partition` already work, and CI runs three hash shards); it waits for a second machine.
Measured but not adopted: starting Paper without the image's init (about 4 s per start) and
reusing warm Paper containers between tests.

## Known gaps after M10

Details and the Paper behaviour for each item are in [`known-differences.md`](known-differences.md).

- Blocks: players break and place blocks with Paper's timing, packet order and limits, and the
  tier-1 and tier-2 block families and the tool transformations behave like vanilla; the
  families still listed in `DEFERRED` (detector rails, sculk) place their default state.
- Ticks: scheduled ticks, block events and random ticks run in vanilla's order inside Paper's
  ticking squares. Plants grow, grass spreads, leaves decay, ice and snow melt and freeze, rain
  and snow fill cauldrons, fire spreads and burns out, and copper, amethyst, coral and dripstone
  change over time; growth and fire are random on both servers, so they are compared with
  Paper by end state and rate. Saplings grow into trees and bone meal grows huge mushrooms,
  fungi and vegetation (world-generation features); mob eggs never hatch (M11). Furnaces, smokers, blast furnaces, campfires, brewing
  stands, hoppers, daylight detectors, jukeboxes, end gateways and shulker lids tick. Paper keeps ticking a chunk a player left for a while and unloads
  nothing while frozen; Plank stops ticking such a chunk at once and unloads while frozen.
- Fluids and redstone: water and lava flow, convert and waterlog, buckets fill and pour, and
  redstone, pistons, dispensers, droppers and the crafter follow vanilla with Paper's changes.
  Pistons, water and bubble columns move entities, pressure plates and tripwire give power and
  TNT is primed by power, fire and flint and steel; pistons, shulker lids and push-up move
  players on the server. Targets and arrows on buttons work since M10b;
  detector rails for vehicles, mob buckets and spawn eggs for mobs (M11).
- Menus: the player inventory, creative mode, the crafting table, the crafter and the storage
  containers work (chests, barrels, ender chests, shulker boxes, dispensers, droppers and
  hoppers), and so do furnaces, smokers, blast furnaces, brewing stands and lecterns. Anvils,
  stonecutters, smithing tables, looms and the other workstations consume the click without
  opening a menu. Containers with a pending loot table cannot be opened. Hoppers move items
  between container blocks but do not reach chiseled bookshelves, decorated pots, jukeboxes or
  shelves.
- Items: every data component is modelled; a stack Plank cannot decode stays locked in its slot
  and is written back unchanged. Bundles have no click rules of their own, and item hashes are verified against Paper with the scripted client
  only (a session with the official client is pending).
- Recipes: every crafting recipe except map extending; unlocks follow the vanilla recipe
  advancements without writing advancement progress. Vanilla's built-in recipes and loot tables
  only (no datapacks).
- Entities: items, experience orbs, falling blocks and primed TNT are simulated as on Paper
  (with its activation range) and saved with their chunks; item frames, paintings, armor
  stands, minecarts, boats, end crystals and leash knots are shown and saved as stored but never
  move, break or carry riders (M11 or later). Projectiles came with M10b and lightning with M11c1;
  vehicles in M11 or later and fishing since the fishing package. Since M11a the zombie, husk, skeleton, cow, chicken and armadillo
  are simulated, and since M11b so are the creeper, spiders, enderman, slime, witch, pig, sheep,
  squids, fish and bat, since M11c1 the other hostile mobs (zombie family, nether mobs,
  guardians, shulker, phantom, illagers) and since M11c2 the ender dragon, the wither, the
  breeze, the creaking and the warden; mobs spawn and despawn naturally; other mobs stay stored.
- Living players: health, damage with armor, enchantments and effects, every status effect,
  food and eating, experience, death and respawn (beds and respawn anchors as spawn points, no
  sleeping) and melee combat follow Paper. Shields, the mace and spears come with M10b (in progress);
  statistics, advancements and teams do not exist (everyone is teamless).
- Light is Paper's (a port of Starlight). Light updates follow block updates by one tick, and
  Plank's own light is saved trusted, in Starlight form, as Paper does (`[light] write-trusted`,
  on by default since the M7+M8 close).
- Commands cover lobby administration, players, chat, world state and, since M7, `/give`,
  `/clear`, `/setblock`, `/fill` and `/recipe`, and since M10 `/summon`, `/kill`, `/damage`,
  `/effect`, `/spawnpoint`, `/experience` and `/attribute` with entity selectors; a minimal `/execute` (`in`, `as`, `at`, `positioned`, `rotated`, `run`) and
  `/tp` across levels since M12; `/data` and commands that need the scoreboard or datapacks come later, and signed command arguments are relayed unsigned.
- Online mode, proxies and signed chat work; the remaining differences (Java exception texts in
  kick reasons, BungeeCord hostnames, chat reports) are listed in the known differences.
- Levels: the overworld, the nether and the end are loaded, ticked in vanilla's order, generated
  and saved in Paper's layout. Players join in their saved level and change level through nether
  portals, end portals and end gateways (with portal search and creation, portal tickets, entities
  and pearls crossing, the end credits), by dying, by `/tp` or by `/execute in`. Since M11c2 the
  end's dragon fight is complete: the dragon spawns and can be re-summoned, its death activates
  the exit portal, and the egg and gateways appear.
- Terrain: new worlds are vanilla-seed noise worlds (`level-type=normal`, `amplified`,
  `large_biomes`, `single_biome_surface`, structures per `generate-structures`), the debug world,
  or superflat (`flat`, `flat_all_dimensions`, with structures, features and lakes when the
  settings enable them); an unknown value is a normal world with a warning. Overworld, nether and
  end reproduce vanilla's terrain, biomes, surfaces, carvers, decoration and structures from the
  seed (M12), and a new world gets vanilla's spawn search. Chunk generation reads no datapacks, and
  old chunks are not blended.
- Worlds must be Minecraft 26.3 data (`DataVersion` 5016–5023): older worlds are refused with an
  instruction to open them once in Paper 26.3. Chunks and player files with other versions are
  kept untouched and not saved (the gate and the safety rules are in
  [ADR 0009](adr/0009-persistence-safety.md)).
- Stored mobs, projectiles, displays, markers and interactions are kept untouched and not sent
  ([ADR 0010](adr/0010-entities-and-poi.md)); POI sections where blocks changed are left for
  Paper to rebuild.
- The world border and `InhabitedTime` are frozen, game rules for systems Plank lacks have no
  effect, and `forceload` chunks are not kept loaded (no command yet).
- Pregeneration runs only when Plank creates a world, and an interrupted run does not resume.
- The join sequence still lacks advancements.
- Movement is replayed on the server with collisions ("moved wrongly", clipping, the flying
  kick with real shapes, the speed check with the server-side velocity); the supporting-block
  resend and the sneaking edge back-off are not ported. Chat is unsigned (offline mode) and has
  no spam throttle.
