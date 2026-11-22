# Known differences from Paper

Differences found by the differential tests against Paper 26.3 or by inspection. The reference
build is `26.3-257` since M9; the rows recorded before M9 were found with builds 251 to 256.
Each one is either intentional or scheduled; nothing here is unknown.

| Area | Paper | Plank | Status |
|---|---|---|---|
| Status `version.name` | `Paper 26.3` | `26.3` | Intentional (server branding) |
| Brand (`minecraft:brand`) | `Paper` | `Plank` | Intentional |
| `chat_type` registry | Adds `paper:raw` (with data, sorted by path between `msg_command_outgoing` and `say_command`) | Vanilla entries only | Intentional until the chat API exists; chat type ids after index 3 therefore differ |
| Heightmap order in chunk packets | Hash-map order (observed `1, 5, 4`) | `1, 4, 5` | Equivalent; tests compare order-insensitively |
| Chunk sending | Moonrise loader: no `chunk_batch_start/finished`, rate-limited by config; 473 chunks at view distance 10 | The same 473 chunks (vanilla `ChunkTrackingView`, two-chunk buffer), sent with vanilla's `PlayerChunkSender` batches paced by client feedback, without Moonrise's rate limiter. A chunk is sent once it and its 8 neighbours are loaded and lit | Intentional (vanilla pacing); a limiter can be added later |
| Chunk loading | Moonrise loader and generation pipeline | Loads a square of view distance + 2 around each player (625 chunks at 10) nearest first, at most 105 loads in flight per player and 512 overall; the client's view distance has no effect | Equivalent area; scheduling differs |
| Join sequence | Also sends server data, chunk cache radius, simulation distance, post effects, entity data, advancements, health, experience and attributes, and the level info a second time after the tab list; `commands` comes after the whole join sequence (Paper builds the tree on its asynchronous command pool and hands it back to the main thread, so whether it precedes the first tick's packets depends on that pool) | Login, difficulty, abilities, held slot, `update_recipes`, permission level followed at once by `commands` (vanilla's position, as for `/op`), recipe book settings and contents, level info, game event 13, ticking state/step, chunk center, window 0 contents (Paper's state ids 1–2), position, join message, tab list, window 0 contents again (3–4); the `crafting_table` unlock on the first tick | Recipes, the recipe book and the inventory arrived with M7; the rest as features land (health, experience, attributes: M10; advancements later); `commands` intentional (Paper's position is a side effect of its asynchronous tree building) |
| `login.levels` | All enabled dimensions (overworld, nether, end) | Overworld only (the same as Paper with the nether and the end disabled). A player saved in another dimension joins the overworld at the same coordinates | Until more dimensions exist |
| Online mode | Session auth through authlib (endpoint discovery, `hasJoined`, skins) | The same flow in `plank-auth`: RSA-1024 key per start, AES-128-CFB8, `hasJoined` through the discovered services host (override with Plank's discovery setting, like `minecraft.api.discovery.host`), skins from the `textures` property | Equivalent |
| `hasJoined` on a dropped connection | The JVM's HTTP client silently retries an idempotent GET once, so a services host that closes the connection sees two requests | One request; both kick with `multiplayer.disconnect.authservers_down` | Equivalent outcome |
| `Internal Exception` kick texts | `disconnect.genericReason` with the Java exception (`Internal Exception: io.netty...`, `java.lang.IllegalStateException: ...`) | The same key with a short Plank text (`Internal Exception: Protocol error`, `Internal Exception: Invalid player name`) | Intentional (no Java class names) |
| BungeeCord forwarded address | A hostname is accepted (`abc/<unresolved>`), and properties seen for the UUID in an earlier login are reused when the host carries none | The address must be an IP literal (otherwise `disconnect.genericReason`); properties come only from the forwarded host | Intentional (IP bans and logs always see an address) |
| Movement validation | Vanilla + Paper checks, including collision ("moved wrongly", clipping into blocks) | Paper's arithmetic checks: invalid values, one position per client tick, the `player_loaded` gate, moved too quickly (Paper formula and allowance), the flying kick, teleport confirmation. No collision checks yet | Physics milestone (M10) |
| Flying kick: first floating move | A first move up off the ground is not counted (the player still counts as standing on its support) | Counted: the floating box is checked against blocks only | Physics milestone (M10) |
| Flying kick: partial blocks and poses | Real collision shapes and the current pose's box | Every non-air block is a full cube; the standing box for every pose; blocks in unloaded chunks count as solid | Physics milestone (M10) |
| Velocity in the speed check | Expected movement from the player's velocity | Velocity is always zero (no knockback, no elytra yet) | M10 |
| Entity pushing | Overlapping players push each other (motion packets, odd-tick tracker updates) | No pushing | M10 |
| Game rules | Every rule is simulated | Every rule is stored, typed, settable with `/gamerule` and saved; `send_command_feedback`, `log_admin_commands`, `reduced_debug_info`, `advance_time`, `advance_weather`, `limited_crafting`, `block_drops`, `max_block_modifications`, since M9 `random_tick_speed`, `water_source_conversion` and `lava_source_conversion`, and since M9b `fire_spread_radius_around_player`, `max_snow_accumulation_height` and `spread_vines` take effect. `player_movement_check`, `elytra_movement_check`, `locator_bar` and `spawn_*` are still hard-coded to their defaults, and rules for systems Plank lacks have no effect | Later milestones |
| Spigot/Paper settings | `spigot.yml`, `paper-*.yml` (tracking range, movement thresholds, chat spam, spam and packet limiters, item obfuscation) | Paper's defaults are compiled in (tracking range, the `use_item_on`/`use_item` spam limiter, the `place_recipe` limit, the sanitising of items shown to other players, and since M9 `water-over-lava-flow-speed` 5, `redstone-implementation` VANILLA, `allow-piston-duplication` false, `allow-permanent-block-break-exploits` false, `disable-ice-and-snow` false, and since M9b every Spigot `growth.*-modifier` 100, `max-growth-height` 3 for cactus and sugar cane and 11/16 for bamboo, the `grass-spread`, `wet-farmland` and `dry-farmland` tick rates 1, `fire-tick-delay` 30, frosted ice on with a 20–40 tick delay, `hopper.cooldown-when-full` true, `hopper.ignore-occluding-blocks` false, `ticks-per.hopper-transfer` 8, `ticks-per.hopper-check` 1, `hopper-amount` 1, ...); no Spigot or Paper file is read. `server.properties` supplies `allow-flight`, `spawn-protection` and `max-chained-neighbor-updates`; `plank.toml [ticks]` supplies Paper's `max-block-ticks` and `max-fluid-ticks` (default 65 536 each) | Until a Plank config file needs them |
| Packet limiter | 500 packets per 7 s per player (kick), and `place_recipe` dropped from the 20th packet within 4 s | Only the `place_recipe` rule, Paper's recipe-spam throttler, the `use_item_on`/`use_item` spam limiter and the listed kicks (negative block sequence, invalid held slot, 20 item drops in one tick); no global limiter | Later |
| Chat | Signed chat with chat sessions; spam throttling; commands; chat reports | Signed chat: sessions validated against the services keys, signature chains, last-seen acknowledgements and the per-receiver signature cache; an already-expired key is accepted like vanilla (messages then get `chat.disabled.expiredProfileKey`). Commands have Paper's spam throttle; chat messages do not yet. Chat reports are client-side only | Later (chat spam) |
| Join message after a rename | `multiplayer.player.joined.renamed` with the previous name | The same, from Plank's `usercache.json` | Equivalent |
| Kick log line | Logs the kick reason | Kicks are logged as `lost connection: Disconnected` | Later |
| Shutdown | Players get quit messages and tab list removals while the server stops | Players are disconnected without quit broadcasts | Later |
| `plank-pregen-radius` | No such key (Paper pregenerates nothing; plugins such as Chunky do) | Plank-only `server.properties` key, read but never written: the pregeneration radius for a newly created world (default 32, 0 disables). A value that is not a number from 0 to 1 875 000 (`MAX_PREGEN_RADIUS`, the world's edge in chunks) is a configuration error and the server refuses to start | Intentional (D18) |
| Datapacks | Datapack recipes, loot tables, tags and registries | Vanilla's built-in data only | Later |

## Commands

| Area | Paper | Plank | Status |
|---|---|---|---|
| Available commands | Every vanilla command plus Bukkit/Paper commands (`version`, `plugins`, `paper`, `tps`, ...) | 37 vanilla commands: `help`, `list`, `kick`, `ban`, `ban-ip`, `pardon`, `pardon-ip`, `banlist`, `op`, `deop`, `whitelist`, `stop`, `save-all`, `save-on`, `save-off`, `transfer`, `say`, `me`, `msg`/`tell`/`w`, `teleport`/`tp`, `gamemode`, `defaultgamemode`, `title`, `tellraw`, `difficulty`, `time`, `weather`, `gamerule`, `seed`, `setworldspawn`, `tick`, `version` (vanilla's), and since M7 `give`, `clear`, `setblock`, `fill`, `recipe`. Others are unknown commands | Later milestones (`kill`, `spawnpoint`, `execute`, `item`, entities, scoreboard) |
| Namespaced copies | `minecraft:tp` etc. are in the tree | Not registered | Intentional for now |
| Tree by op level | Level 0 does not get `list`; a level-2 op gets every vanilla command (Bukkit permissions) | Vanilla's requirements: `list` at level 0, only level ≤2 commands at level 2 | Intentional (vanilla) |
| `/op` and `/deop` order | The new tree is sent after the admin broadcast | The tree is sent before it | Equivalent |
| Leave message after `/kick` | The player's plain name | The display name | Later |
| Chat type registry | An extra `paper:raw` entry, so the network ids of later entries shift | Vanilla's entries only | Equivalent (each id matches its own registry) |
| `/banlist` order | Java `HashMap` order | Insertion order | Equivalent (unordered in Paper) |
| Parse errors | One red message (error, newline, context with `<--[HERE]`) | The same | Equivalent (vanilla sends two messages) |
| Signed command arguments | `/msg`, `/say`, `/me` arguments are verified and relayed signed | Parsed; the signatures are not verified, so the messages are relayed unsigned (`disguised_chat`) | Later |
| Unsigned commands that need signing | Refused under `enforce-secure-profile` | Run | Later |
| `/save-off` | Stops all world saving | Stops chunk autosave; chunks unloaded meanwhile are still saved | Intentional (never lose data) |
| `/save-all flush` | Blocks the main thread until the flush ends | Answers when the storage reports the flush done; the game keeps ticking | Intentional |
| `/setworldspawn` console text | `... [0.0, 0.0] in minecraft:overworld` | The packet sent to players is the same; the console/RCON text uses the older four-placeholder English string | Later (English table) |
| `/gamerule` literal order | Hash order of the rule map (varies) | Registry order | Equivalent (unordered in Paper) |
| `facing` in `/tp` | Vanilla's `atan2` lookup table | Exact `atan2` | Equivalent within rounding |
| `/give` pickup animation | A stack that fits completely also spawns a fake item entity that plays the pickup animation and is removed | No fake item; the pickup sound, the inventory changes and the feedback are the same | Later |
| Block NBT in `/setblock` and `/fill` | The block entity reads the SNBT with its own loader, which also resets the fields the compound leaves out | The SNBT is merged into the block entity's saved compound | Later |
| Item sub-predicates in `item_predicate` (`/clear`) | Every `predicate~value` type | `count`, `damage` and `custom_data`; the others fail with `arguments.item.predicate.malformed` | Later |
| Item argument errors | `arguments.item.component.malformed` carries the codec's own message | The same key with Plank's wording of the codec failure | Equivalent |
| IP bans | IPv6 addresses compared by their first group (vanilla bug) | Full address | Intentional |
| Ban dates | JVM default time zone | Local time zone on Linux; UTC on Windows (no tz database) | Intentional |
| Legacy list files (`ops.txt`, `banned-players.txt`) | Converted once | Ignored with a warning | Intentional |
| `white-list` default | `true` in a new `server.properties` | `true` in a new file; `false` (with a notice) when an existing file lacks the key | Intentional (no lock-out on upgrade) |
| `rcon.ip` | Read | Not read; RCON binds to `server-ip` | Later |
| Console completion | JLine tab completion | None | Later |

## Blocks and interaction

Breaking, placing and block updates (M7, [ADR 0015](adr/0015-block-interaction.md)). Plank
follows Paper wherever a vanilla client can see it: digging is timed by the wall clock,
placement captures and replays its changes with the sound at the clicked block, and Paper's
limiters and kicks apply.

| Area | Paper | Plank | Status |
|---|---|---|---|
| Scheduled ticks | Run: sand and gravel fall, fluids flow, coral dies, ... | Run since M9 in vanilla's order and saved in vanilla's form ([Ticks, fluids and redstone](#ticks-fluids-and-redstone)); since M9b the growth, decay, fire, coral, frosted ice, composter, lectern and dripstone ticks do what vanilla's do. Only the ticks of falling blocks still run and do nothing: those blocks stay where they are | M10 |
| Block behaviour families | Every block class places, updates and survives by its own rules | Tier-1 families follow vanilla (stairs, slabs, doors, trapdoors, beds, fences, gates, walls, panes, torches, signs, banners, skulls, ladders, buttons, lanterns, chests, plants on their soil, leaves, counters such as candles and snow layers, falling blocks, ...), and so do the tier-2 families (multiface sheets and vines, huge mushroom blocks, chorus, scaffolding, campfires, lecterns, bells, tripwire connections, mangrove roots, farmland and paths, sugar cane, cactus, cocoa), the axe, hoe and shovel transformations, which read the `block_transformer` registry, since M9 the redstone components, pistons, liquids, bubble columns and water plants, and since M9b the growing plants (cave, twisting and weeping vines, bamboo and its sapling, small dripleaf, attached stems, pitcher crops, propagules, hanging moss, mossy carpet, shelf mushrooms), rails, fire, soul fire and nether portals, the daylight detector, pointed dripstone and sulfur spikes, and shelves. `DEFERRED` lists the rest with their milestone, and they place their default state: big dripleaf and its stem and detector rails (M10); sculk sensors, sculk shriekers and potent sulfur (M11) | M10, M11 (`DEFERRED`) |
| Tier-2 block details | Scaffolding items build at the end of the column; copper chests of different weathering pair when placed; tripwires arm; using a chiseled bookshelf, cake, bed, cauldron, decorated pot or vault does what the block does | A scaffolding item clicked on scaffolding places next to the clicked face; copper chests pair at placement only with the same block; tripwires stay as placed; the listed blocks do not consume the click; tilling rooted dirt drops hanging roots from a hand-written stand-in for its loot table, ignoring `block_drops`; command, structure and jigsaw blocks consume a creative operator's click but send no block entity data for the screen. Campfires, lecterns, composters, jukeboxes and shelves work since M9b | Later |
| Placement obstruction | Any entity with a collision box blocks a placement | Only players; stored mobs are not loaded (item entities never block, as in vanilla) | M11 |
| Experience and infested blocks | Ores drop experience orbs; infested blocks spawn silverfish | Neither | M10/M11 |
| Digging and status effects | Haste, Mining Fatigue and Conduit Power change the dig speed | No status effects exist yet; the speed comes from the tool, Efficiency, the attributes' defaults, water and the ground | Later (effects) |
| Enchantment effects | Every effect applies | Efficiency (dig speed), Unbreaking (item damage) and the loot conditions and functions (Silk Touch, Fortune); explosion conditions in loot tables always pass (there are no explosions) | Later |
| Arm swings | `swing_animation` takes its type and duration from the held item's `swing_animation` component | Always the default swing (`WHACK`, 6 ticks) | Later |
| Menus outside M7 | Anvils, grindstones, stonecutters, smithing tables, looms, enchanting tables, cartography tables and beacons open their menus; villagers and wandering traders trade | Using one of these blocks consumes the click without opening a menu (its block entity is untouched); there are no merchants. The crafter opens its menu since M9; furnaces, smokers, blast furnaces, brewing stands and lecterns open theirs since M9b | Later (merchants with mobs, M11) |
| Loot-table containers | Opening a container with a pending `LootTable` rolls the loot into it first; breaking it in survival rolls it and drops it; a comparator reading it rolls it too | Cannot be opened (nothing is sent, the key stays). Survival breaking is refused like a cancelled break: the block stays and is resent to the player (with its block entity data when the type has an update packet; `blocks_differential` pins it); creative breaking removes it without its loot. A comparator reads the fill of the contents as saved, without rolling the loot | Until chest loot can be rolled (`exploration_map` needs structures) |
| Blocked chests | A chest does not open under a redstone conductor or a sitting cat | The conductor test uses the probed `isRedstoneConductor` flag since M9; there are no cats | M11 (cats) |

## Ticks, fluids and redstone

Scheduled ticks, block events, random ticks, water and lava, redstone and pistons (M9,
[ADR 0017](adr/0017-scheduled-ticks-and-tick-phases.md),
[ADR 0018](adr/0018-fluids-redstone-and-live-block-entities.md)). Paper with its default
configuration is the oracle; the tick, fluid and redstone differential suites pin the rows they
can observe in `KNOWN_TICKS`, `KNOWN_FLUIDS` and `KNOWN_REDSTONE` ([testing](testing.md#ticks-fluids-and-redstone-m9)).
What M9b changed in these tables is listed under
[Growth, fire and ticking block entities](#growth-fire-and-ticking-block-entities).

### What comes later

| Area | Paper | Plank | Status |
|---|---|---|---|
| Falling blocks | Sand, gravel, concrete powder, anvils, dragon eggs and suspicious sand and gravel fall as falling block entities; scaffolding that loses its support falls; a pointed dripstone stalactite that loses its support falls | They stay where they are: their scheduled ticks run and do nothing. Scaffolding that vanilla destroys is destroyed with its drops; scaffolding that would fall stays; an unsupported stalactite stays (`blocks_differential` pins a sand block that falls in Paper) | M10 |
| Block entities that tick | Bells (the shake that reveals raiders), beacons, conduits, spawners, trial spawners, vaults, sculk blocks, beehives and the creaking heart tick | None of these tick. Since M9b moving pistons, crafters, furnaces, smokers, blast furnaces, brewing stands, campfires, hoppers, daylight detectors, jukeboxes, end gateways and shulker boxes do ([Growth, fire and ticking block entities](#growth-fire-and-ticking-block-entities)) | M10, M11 |
| Entity redstone | Pressure plates, tripwire hooks (an entity on the string), targets hit by projectiles, arrows on wooden buttons, lightning rods, detector rails and sculk sensors give power; comparators read item frames and creaking hearts | None of them gives power; comparators read 0 from item frames and creaking hearts | M10 (entities, detector rails), M11 (sculk, creaking) |
| Entity side effects | Pistons push and drag entities; farmland and paths turning to dirt and growing snow layers push players up; bubble columns and flowing water move entities; an opening shulker box lid pushes entities; cactus, sweet berry bushes, fire, campfires and magma blocks hurt entities; entities trample farmland and turtle eggs; Frost Walker makes frosted ice; lightning sets fires; nether portals carry entities and spawn zombified piglins; end gateways teleport entities | Blocks move, hurt or carry no entity; nothing tramples, lightning never strikes, portals and end gateways only stand (a portal's random tick does nothing; a gateway sends its beam) | M10, M11 |
| Dispensers | Every dispense behaviour, those that spawn or equip entities included | Behaviours that would spawn an entity do nothing (no item used, no level event): projectiles (fire charges included), spawn eggs, armour stands, primed TNT, mob buckets, and boats and minecarts where vanilla would place them (where vanilla drops them, they are dropped). With no entity to find, equippable items and chests are dropped, shears (except on a full beehive) and brushes fail, and carved pumpkins and wither skeleton skulls fail instead of completing a golem or a wither. Bees stay in a beehive harvested with shears. Bone meal and flint and steel work since M9b; flint and steel facing TNT fails ([TNT and fire](#growth-fire-and-ticking-block-entities)) | M10, M11 (entities) |
| Droppers and crafters filling containers | Insert into every container block in front (chiseled bookshelves, decorated pots, jukeboxes and shelves included) and into container entities (minecarts with chests or hoppers, chest boats) | Insert into chests of every kind, barrels, shulker boxes, dispensers, droppers, hoppers and crafters, and since M9b into furnaces, smokers, blast furnaces, brewing stands, composters and jukeboxes (one playable disc into an empty jukebox), with the receiving hopper's transfer cooldown; in front of any other block the item is dropped. No container entities | Later (the other blocks), M10 (container entities) |
| Mob buckets | A bucket of fish, an axolotl, a tadpole or a sulfur cube pours its water and releases the mob | Using one does nothing; dispensers ignore them | M11 |
| TNT | Power primes TNT | Powered TNT stays | M10 |
| Advancement triggers | Crafting with a crafter and filling or emptying buckets fire their advancement triggers | No trigger runs | Until advancements exist |
| Particles of block actions | Water emptied where water evaporates (the nether) sends smoke; a water bottle dispensed onto dirt that turns into mud sends splash particles; a playing jukebox sends note particles every 20 ticks | The sound and the block change only: the domain's outbox carries particles only for the eyeblossom's trail (M9b) | Later |

### Deliberate and measured differences

| Area | Paper | Plank | Status |
|---|---|---|---|
| Redstone implementation | `redstone-implementation` also offers Eigencraft and Alternate Current; a world whose `level.dat` enables the `redstone_experiments` feature runs the experimental wire evaluator | Vanilla's default evaluator only (Paper's default); a world with `redstone_experiments` logs one warning at startup and runs vanilla redstone | Intentional (D24) |
| Edge of the loaded area | Redstone and pistons that read a chunk that is not loaded load it synchronously; fluids skip such cells | Reads in a chunk that is not loaded see air; fluids skip such cells, as in Paper | Intentional (D31) |
| Tick ties between chunks | Ties of (priority, sub-tick) between scheduled ticks of different chunks, possible only for saved ticks unpacked in the same tick, follow Paper's hash maps and priority queue | Broken by ascending packed chunk position (pinned in `differential_ticks`) | Intentional (D4) |
| Ticking after the player leaves | Kept ticking a chunk the player walked one chunk away from for at least five frozen steps while it stayed loaded (`differential_ticks`); after a 42-chunk teleport it ran the old chunk's ticks for about 10 s, until the chunk unloaded (spike S8; cause unknown) | A chunk stops ticking at the first ticking-level update (step 5b) after it leaves the player's square | Pinned in `differential_ticks`; to revisit once Paper's rule is known |
| Unloading while frozen | Unloads nothing while the game is frozen with `/tick freeze` | Unloads a chunk nobody needs after the usual delay (200 ticks, frozen ticks included) | Later; pinned in `differential_ticks` |
| View distance 2 | Behaves as view distance 3: sends `ViewArea(c, 3)`, loads the square of radius 5 and ticks with `T = min(simulation distance, 3)` | Sends `ViewArea(c, 2)` (M3), loads the square of radius 4 and ticks with `T = min(simulation distance, 2)` | Later (servers at view distance 2 only) |
| Debug subscriptions | Every `minecraft:debug_subscription` is served to operators; operator rights are checked at each send; the update cascade of an RCON or console command is sent at once | Only `minecraft:neighbor_updates` is served (other requested ids are kept and ignored); operator rights are checked at each request and at the end of each tick, so an `/op` or `/deop` between ticks counts from the end of the next tick; the cascade of an RCON or console command goes out with the next tick's first drain (a player's packet sends its cascade at once, as in Paper) | Later |
| Comparator `OutputSignal` | Written into the block entity without `setChanged`, so a new value alone leaves the chunk unchanged on disk | A new value marks the chunk unsaved, so it reaches disk with the next save | Intentional (the saved value is never stale) |
| Moving pistons on disk | A moving piston's progress changes without marking its chunk unsaved; a save while blocks move writes the chunk only if something else changed it | Every progress step is written through to the block entity and marks the chunk unsaved, so a save while blocks move rewrites the chunk with the current progress | Intentional (the saved value is never stale) |
| Comparator updates on shift-clicks | Quick moves into or out of an external container slot notify comparators as many times as vanilla's `moveItemStackTo` and `onTake` call `setChanged` | The same counts for merges (one), an empty slot filled (the slot's `setItem`, `Slot.set`'s and the pass's own) and a source slot left non-empty (one), sent before the click's slot updates (`differential_block_entities`); the dispenser and crafter menus' extra `onTake` after a quick move is not counted (one update fewer); the comparator's output and timing are the same | Later (dispenser and crafter only) |
| Note-block sound seeds | Drawn from the level's random source for sounds | Taken from the application's sound seed source, like every other block sound | Equivalent (random either way; not compared) |
| Paper's trapdoor wire break | A trapdoor opened by power first removes redstone wire on top and pops one redstone item | The wire is removed the same way and its loot (one redstone) is dropped through the usual drop path | Equivalent |
| Fluid shapes in ray traces | A flowing fluid's ray shape is cached per fluid state the first time it is traced, so the height of the first position traced (a full block when the same fluid is above it) sticks for the server's lifetime | Every position is traced with its own height (buckets, lily pads, frogspawn) | Intentional (vanilla's result depends on what was traced first) |
| `/setblock` with `moving_piston` | No block entity: only a piston creates the moving piston's block entity | A `minecraft:piston` block entity with the common keys only | Later |
| Stale lava ticks | A `flowing_lava` tick left on a cell that its own fluid tick raised and its `onPlace` converted is saved with a delay of 30 or 120, drawn from the level random | The same entry, with its own draw | Equivalent (random either way); the suites and the world lab excuse only that entry's delay (D23) |
| Randomness of ticks | One level random and Moonrise's random-tick random, seeded at startup | The same algorithms (Java's LCG, Moonrise's `SimpleRandom`, the position LCG), seeded from the clock | Equivalent (random either way); suites compare end states and rates |

## Growth, fire and ticking block entities

Plants, spread and decay, fire, ice and snow, ticking block entities, hoppers, the daylight
detector and rails, and the change-over-time blocks, bone meal and small tickers carried over from
M9 (M9b, [ADR 0019](adr/0019-growth-fire-and-ticking-block-entities.md)). Growth, spread, decay
and fire draw from unseeded randoms on both servers, so the suites compare them by end state,
invariant or rate ([testing](testing.md#growth-fire-and-ticking-block-entities-m9b)); the growth,
fire, rail and block-entity suites pin what they observe in `KNOWN_GROWTH`, `KNOWN_FIRE`,
`KNOWN_RAILS` and `KNOWN_BLOCK_ENTITIES`.

M9b removed these rows from the tables above: "Growth and decay", "Shulker box lids" (pushing
entities moved to "Entity side effects"), "Rails" (detector rails moved below), "Placed kelp"
(a placed head gets its random age), "Ticker order at load" (now below, as equivalent), "Empty
`components` in block entities" (every block entity saves `components: {}`) and "Hoppers" (now
below); "Scheduled ticks", "Block behaviour families", "Tier-2 block details", "Menus outside
M7", "Block entities that tick", "Entity redstone" (lecterns pulse), "Dispensers" (bone meal,
flint and steel) and "Droppers and crafters filling containers" lost their M9b parts. The M9b
fix batches closed "Shelves" (comparators read a shelf toward them; a powered shelf swaps with
the hotbar) and "Berry harvests and popped items" (the harvest's random sequence and
`block_drops`), and narrowed "Jukeboxes" and "Hoppers".

### What comes later

| Area | Paper | Plank | Status |
|---|---|---|---|
| Trees and features | Saplings and planted mangrove propagules grow into trees, mushrooms into huge mushrooms; bone meal grows trees, huge mushrooms, fungi, azalea trees and the vegetation of moss blocks, grass blocks and nylium | A sapling or planted propagule advances to stage 1 and stops there: the tree grower fails as an obstructed tree does and nothing changes; bone meal on a stage-1 sapling is used up for nothing. Mushrooms spread but never grow huge. Mushrooms, fungi, azaleas, moss blocks, grass blocks and nylium are not bone meal targets (nothing is used and the click passes on). When a random tick's tree attempt fails, Paper's tree capture still notifies the sapling's neighbours once more (an observer beside it fires); Plank does this after bone meal only | M12 (world-generation features); pinned in `differential_growth` |
| Mob-hatching blocks | Turtle eggs hatch turtles, sniffer eggs a sniffer, frogspawn tadpoles and dried ghasts a ghastling, with their hatch sounds | The stages run and the hatch step keeps the block, so nothing is lost from saves: turtle eggs crack to hatch 2 and stay there (rolling again on each random tick), sniffer eggs and frogspawn re-schedule their hatch tick, dried ghasts keep running their hydration; no hatch sound, no level event 2001, no mob | M10, M11; pinned in `differential_growth` (turtle eggs) |
| TNT and fire | Fire that burns TNT, flint and steel or a fire charge used on TNT, and a dispenser's flint and steel facing TNT prime it: the block goes, a primed TNT entity appears (`entity.tnt.primed`) and the flint and steel is damaged | Nothing is written to the TNT (the fire's random draws still happen, and fire may spread beside it); a click on TNT with flint and steel or a fire charge is consumed with no effect; the dispenser fails with level event 1001 and the TNT stays | M10 (primed TNT) |
| Furnace experience | Taking a furnace's, smoker's or blast furnace's result pays the experience of the recipes used and clears `RecipesUsed`; breaking the block pays it too | Taking the result awards the recipes (`recipe_book_add`) and keeps `RecipesUsed` as it is, so experience can be paid once orbs exist; no experience is paid, and breaking the block drops its items without it | M10 (experience orbs) |
| Hoppers | Pick up item entities, move items to and from minecarts with chests or hoppers and chest boats, and reach chiseled bookshelves, decorated pots, jukeboxes and shelves | Move items between every container block of "Droppers and crafters filling containers" (the composter included) with Paper's hopper settings fixed at their defaults; no item entity pickup and no container entities; chiseled bookshelves, decorated pots, lecterns and shelves count as no container; a jukebox takes one playable disc when it is empty, and a hopper below pulls the disc back out | M10 (entities); later (the other blocks) |
| Jukeboxes | A playing jukebox sends note particles and `jukebox_play` game events every 20 ticks; a jukebox block entity removed (the block broken or its chunk unloaded) sends level event 1011 | Neither the particles nor the game events. A removed jukebox stops a playing song and drops its disc, and its block entity's removal sends 1011, so a playing jukebox broken sends 1011 twice, as read from the sources (not captured against Paper); a jukebox whose chunk unloads sends no 1011 | Later |
| Detector rails and big dripleaf | Detector rails give power under a minecart; big dripleaf tilts under an entity | Placed in their default state and inert; detector rails count as rails for their neighbours (shapes and removal updates) | M10 |
| Copper chests weathering | A copper chest does not weather while a player within its viewing box has it open | A copper chest does not weather while any player has it open, wherever the player is | Later |
| Game events | Block changes, item uses, a playing jukebox and other actions emit game events that sculk sensors, wardens and allays hear | No game event is emitted | M11 (sculk) |

### Deliberate and measured differences

| Area | Paper | Plank | Status |
|---|---|---|---|
| Random delays | Fire (30–39), coral (60–99), frosted ice (60–120 when placed, then 20–40) and eyeblossom cascade tick delays are drawn from the level random | The same draws from Plank's own level random | Equivalent (random either way); the suites and the world lab compare these saved delays by window (M9b D3) |
| Ticker order at load | Block entities loaded with a chunk join the ticker list in the iteration order of the chunk's fastutil hash map, filled in the order of the saved `block_entities` list (spike S1b) | The same order, rebuilt from the positions: exact for chunks Paper saved; for chunks Plank saved (block entities in (y, z, x) order) only positions that collide in the map can come out in another order | Equivalent (M9b D24) |
| Growth randomness | Random ticks, scheduled ticks, placement and loot draw from unseeded randoms | The same algorithms and draw order, seeded from the clock; Paper's growth rolls are drawn in Paper's form with every growth modifier at 100 | Equivalent (random either way); suites compare end states, invariants and rates (M9b D3) |

## Items and inventories

Item stacks, menus and item entities (M7, [ADR 0014](adr/0014-items-and-game-domain.md)).

| Area | Paper | Plank | Status |
|---|---|---|---|
| Undecodable stacks | Every vanilla stack decodes; vanilla drops a saved entry it cannot read and loses it at the next save | A stack Plank cannot decode stays in its slot as a locked stack: written back unchanged, shown to the client as the bare item (id and count, or an empty slot for an unknown id), and every click, quick move, swap, creative set, drop or pick touching it is refused with a resync. Logged once per holder per load. An item entity whose `Item` cannot be decoded is kept as an opaque entity (saved, not sent) | Intentional (never lose data) |
| Item sub-predicates in `can_place_on` / `can_break` | Exact component matchers and every partial item sub-predicate (`DataComponentPredicate` types) | Exact component matchers only; a stack whose adventure predicate uses a sub-predicate loads as a locked stack | Later |
| Inline dialogs in text | A `show_dialog` click event with an inline dialog hashes through the dialog's schema | Inline dialogs are kept as their NBT tree, so their hash can differ from the client's; the server then resends the slot and the client heals. References to registered dialogs (the usual form) are exact | Later (dialog schema) |
| Holder-set tags in components | A tag missing from its registry is refused | Tags are not checked against the registry's tags (not every registry's tags are available offline); an unknown tag is kept and matches nothing | Later |
| Text key order in item NBT | Multi-key text compounds inside components (a styled `custom_name`) are written in hash order (`bold, color, text`) | Written in vanilla's field order (`text, color, bold`) | Equivalent (bytes only: hashes sort map entries and tests compare compounds as maps) |
| Bundles | Bundles have their own click rules and `bundle_item_selected` | A bundle behaves like any other item in clicks (the client's prediction is corrected by the resync); `bundle_item_selected` is ignored | Later |
| Equipped item attributes | `attribute_modifiers` of equipped items and enchantment attribute effects change the player's attributes (`update_attributes`) | Not applied: the player's attributes stay at their base values. Digging adds the held stack's Efficiency on its own | Later |
| Item sanitising settings | The sanitising of stacks shown to other players is configurable | Paper's default always applies (a `container` sent empty, bundle fullness as paper stacks, one charged projectile) | Until a Plank config needs it |
| Item entity physics | Full entity physics: fluids, block speed factors, bouncing, merging of nearby stacks, hopper pickup, damage, bobbing, Paper's activation range | Gravity, drag, ground friction and a per-axis sweep against the blocks' collision boxes (without the random offset of offset blocks); stuck items are pushed out like vanilla. No fluids, merging, hopper pickup, damage, bobbing or activation range | M10 |
| Item entity randomness | One random source per entity | One random source per level: vanilla's distributions, other sequences | Equivalent (random either way) |
| Saved item entities | Paper adds its own `Paper.*` and `Bukkit.*` keys | A new item is saved with vanilla's key set; a loaded item keeps every key it had | Intentional (Plank is not Paper) |

## Recipes

Crafting and the recipe book (M7).

| Area | Paper | Plank | Status |
|---|---|---|---|
| Stonecutter, smithing and loom recipes | Crafted in their menus | Loaded and sent (`update_recipes`, the recipe book), but the menus do not exist: using these blocks consumes the click without a menu | Later |
| `map_extending` | Extends a filled map with paper in a crafting table | Never matches: Plank has no map data | Later (maps) |
| Advancements | Recipes are unlocked by the hidden recipe advancements; a completed one (any criterion, including knowing the recipe) never fires again, so a recipe taken with `/recipe take` stays locked; progress is saved in `advancements/<uuid>.json` and `update_advancements` is sent | A narrow evaluator grants the same recipes from the same criteria (`inventory_changed`, `enter_block` in water, the first tick), skipping every recipe known since the book was loaded, so a taken recipe stays locked for the session; no progress is written (Paper's file is left untouched), so after a rejoin a recipe taken earlier is unlocked again by its criteria, and no `update_advancements` is sent | Until advancements exist |
| Recipe-book placement | When several items satisfy a tag ingredient, the one placed follows hash-map order | Inventory slot order, then the grid | Equivalent (unordered in Paper) |

## Light

Plank lights chunks with a port of Paper's Starlight engine (M8,
[ADR 0016](adr/0016-light-engine.md)), so levels and section states are Paper's; what differs is
when light is computed and how Plank's own light is saved.

| Area | Paper | Plank | Status |
|---|---|---|---|
| Light update timing | Light is computed on worker threads: a `light_update` usually reaches players one tick or more after the block change, under load later, and in the same tick for an edit made between ticks | One light pass per tick, after the tick's block changes; its `light_update`s open the next tick's broadcast, before that tick's block updates. A block changed by a packet or a command is therefore lit one tick after its `block_update` | Intentional (deterministic); tests compare light by content, not by tick |
| Lighting loaded chunks | On worker threads, as the chunk's LIGHT step | On the game thread, at most `[light] chunks-per-tick` (default 32) chunks per tick, first loaded first | Equivalent result; scheduling differs |
| Order of light work | A chunk's changed positions are walked in Java `HashSet<BlockPos>` order | The same order, emulated, except Java's tree bins (a bucket holding more than eight positions in a table of at least 64 buckets) | Equivalent in practice (needs nine positions sharing their low hash bits) |
| Light Plank computed, on disk | Paper writes its light in Starlight form (`isLightOn:0b`, `starlight.light_version:10`, section states) and trusts it on reload | With `[light] write-trusted = true` (the default since the M7+M8 close) the light the engine computed is written in Starlight form and trusted on reload, like Paper's. With `false` it is written without Starlight states, so Paper relights those chunks when it loads them; Paper's trusted light that Plank's engine changed is rewritten the same way. Never `isLightOn:1b`. Remaining gap: a block change near the edge of the loaded area can clear light that came from a chunk that is not loaded (Paper always has that ring loaded); it comes back when that chunk is lit, but a save before then keeps the lower light | Trusted by default (D36); edge ring: M13 chunk system |

## World data

How Plank reads and writes Anvil worlds compared with Paper. The safety rules behind most rows
are in [ADR 0009](adr/0009-persistence-safety.md).

The former row "Light of untrusted chunks" is gone: since M8, chunks without trusted light are
lit by Plank's port of Starlight, as Paper does (see [Light](#light)).

| Area | Paper | Plank | Status |
|---|---|---|---|
| `InhabitedTime` | Grows while players are near | Frozen at the loaded value (a replaced proto's value is carried over) | Until local difficulty matters (M10–M11) |
| Noise (non-flat) worlds | Generates missing chunks | Serves missing or non-FULL chunks as empty air chunks and never saves them; pregenerate such worlds with Paper | M12 |
| Flat world features | Generates lakes, features and structures when the settings enable them | Generates layers and biome only, with one startup warning per ignored setting; structure starts stored in proto chunks are kept | Later worldgen work |
| Corrupt region header entries | Moonrise recalculates headers | No header recalculation. Entries that cannot point at data are cleared, as vanilla does; entries with a sector count of 0 and overlapping entries are protected: never written or freed | Intentional (never lose recoverable data) |
| Corrupt or unreadable chunks | Logged, then regenerated over | Kept on disk untouched; served from the generator in memory (or empty) and never saved that session. An I/O error is treated like corruption, never as a missing chunk | Intentional |
| Chunks with an unsupported `DataVersion` | Upgraded by the datafixer | Refused (supported: 5016–5023), kept untouched and served from the generator in memory | Intentional (no datafixer) |
| Chunks over 500 MiB compressed | Deleted | `TooLarge`: the previous copy on disk is kept and the chunk is not saved again that session | Intentional |
| Crash safety | Process crashes only: no fsync orders data before the header | The same: a process crash leaves the old or the new copy; power loss is not covered | Equivalent |
| SavedData and `level.dat` writes | SavedData written in place | SavedData written to a temp file and renamed; `level.dat` uses vanilla's temp file and `_old` rotation | Intentional (atomic) |
| Renames on Windows | Vanilla retries a failed rename 10 times immediately | Up to 12 attempts with exponential backoff (10 ms doubling, capped at 320 ms; about 2.2 s in total), because an antivirus or indexer handle on a just-written file can outlast immediate retries | Intentional |
| Backup file names | `level.dat_corrupted_<date>`, `<uuid>_corrupted_<date>.dat` in local time | The same names, with the date in UTC (`yyyy-MM-dd_HH-mm-ss`) | Intentional (deterministic) |
| `Bukkit.Version` in `level.dat` | Written by Paper | Not written by Plank (kept when present) | Intentional (Plank is not Paper) |
| Vanilla-layout import | `VanillaWorldMigration` moves files, migrates a legacy `level.dat` PDC and deletes `uid.dat` | Copies the per-dimension files and creates `paper/metadata` and `paper/level_overrides` only where missing, never deletes or migrates anything (`uid.dat` seeds the world UUID and stays) | Intentional |
| Forced chunks | `forceload` chunks stay loaded | Not kept loaded (no `forceload` command yet) | Later |
| World border | Simulated and saved | The default border is sent; the saved border is left untouched on disk (weather and game rules are simulated and saved since M6) | Later milestones |
| Loot random sequences | Positions saved in `random_sequences.dat` and continued after a restart | Every sequence starts again from the world seed in each session; the file is left untouched | Later |
| Stopping | A JVM shutdown hook saves on SIGINT, SIGTERM and SIGHUP and on console close | `stop`, Ctrl-C, SIGTERM and SIGHUP (Unix) and console close, Ctrl-Break and system shutdown (Windows) run the full save (players, chunks, `level.dat`, IO drain). The save can take longer than the default grace periods: use `docker stop -t 60` (or `stop_grace_period`) and a systemd `TimeoutStopSec` of a minute or more. Windows kills a process about 5 s after its console window is closed, so stop with `stop` or Ctrl-C there. SIGKILL loses everything since the last autosave | Equivalent |
| Pregeneration | None built in | A new world is pregenerated before the network binds; an interrupted run is **not** resumed on a later start. With `[light] write-trusted` on (the default) each region is lit with a one-chunk margin and written with trusted light; with it off, chunks are written unlit and lit when they load | Intentional (D18) |

## Players

| Area | Paper | Plank | Status |
|---|---|---|---|
| Spawn position | `PlayerSpawnFinder` picks a safe spot near the world spawn | The world spawn block's bottom centre, no spawn finder | Until block rules exist |
| Out-of-range `Pos` | Kept raw by vanilla's final `snapTo` | ±∞ is clamped to ±3.0000512E7 (x, z) and ±2.0E7 (y); NaN kicks, as in vanilla | Intentional |
| Dead players | Respawn flow | A stored `Health ≤ 0` puts the player at the spawn with full health | Until death and respawn exist |
| Player file with an unsupported `DataVersion` | Upgraded by the datafixer | The player joins at the spawn and the file is never written that session (warning on every join) | Intentional (no datafixer) |
| Unreadable player file (I/O error) | Logged, then the player joins as a new player | The join is refused with "Your player data could not be read; please try again later."; nothing is written or backed up | Intentional |
| Corrupt `.dat_old` | Not backed up | Backed up too (Plank's next save would rotate it away) | Intentional |
| `RootVehicle` | Respawns the vehicle at its saved position and remounts the player | The vehicle is kept; when the player's position changed, the vehicle's `Pos` follows it | Until entities exist |
| When player data loads | During configuration, with a 7×7 chunk preload | After configuration (a problem kicks in the play state); no preload | Intentional |
| `force-gamemode` | Applied | Not read; `/defaultgamemode` changes only new players | Later |

## Block entities and entities

Block entity validation on load and the 750-per-chunk overflow into separate
`block_entity_data` packets are ported since M7, so their rows are gone.

| Area | Paper | Plank | Status |
|---|---|---|---|
| Entities | Loaded, simulated and sent | Players are tracked and sent (M4). Item entities are simulated, sent and saved in `entities/` (M7). Every other stored entity is kept byte for byte in disk order, frozen and not sent | M10/M11 ([ADR 0010](adr/0010-entities-and-poi.md)) |
| Fresh block entities of game-master and ticking blocks | A new spawner, command block, vault or sculk sensor saves its default fields | Saved with the common keys only (their fields are not modelled yet); every other new block entity gets vanilla's default fields (the crafter's since M9, with the block's `triggered`; since M9b the furnaces', brewing stands', campfires' and hoppers' with the types Paper writes) | Later (the milestones that run them) |
| Points of interest after edits | POI records follow every block change | A `poi/` section in which Plank changed blocks is rewritten `Valid:0b`, so Paper rebuilds it from the blocks when the chunk next becomes FULL. Plank reports changed sections, not positions, so the records at the changed blocks stay in the file until that rebuild | Equivalent after Paper's rebuild |
| NBT key order on disk | Hash-map order (fastutil) | A fixed order (vanilla's insertion order); block entities in (y, z, x) order | Equivalent; tests compare compounds as maps |

## World lab

Difference categories that `worldlab` (`crates/plank-worldlab`, see `docs/testing.md`) labels
"known" instead of failing a comparison. `Scope` is `disk`, `net` or `*`; `Category` is a token
from the report (`blocks.state`, `light.sky.state`, `ticks.fluid`, `chunk.only_left`, ...). Rows
are added only after a real run, and only with an explanation, except a rule the design fixes in
advance: `ticks.fluid` carries D23's stale-lava rule, which the `ticks` mode applies to that one
kind of entry, and `ticks.block.random_delay` carries M9b D3's random-delay windows (a row
for it, or for `ticks.block`, only explains those entries).

Plank sends vanilla's 473-chunk view (213 at view distance 6), the same set Paper sends; the
join differentials check that set. The `net` rows `chunk.only_left` / `chunk.only_right` below
only cover chunks outside the squares `compare-net` awaits: which of those arrived before the
capture ended depends on how fast each server streams (Paper sends slower), not on what it
sends. A chunk of an awaited square is never excused (`chunk.missing`).

| Scope | Category | Reason | Status |
|---|---|---|---|
| net | `chunk.only_left` | Outside the awaited squares a chunk is in a capture only if it arrived before the capture ended: streaming speed, not the chunk set (measured at M7+M8 close: Plank 3 chunks ahead at radius 7) | Timing; permanent |
| net | `chunk.only_right` | Same as `chunk.only_left`, for chunks only Plank had sent when the capture ended | Timing; permanent |
| disk | `ticks.fluid` | D23: a `flowing_lava` tick left on a cell that its own fluid tick raised and whose `onPlace` then converted it (water at UP, N, S, W or E) is saved with a delay drawn from the level random, 30 or 120 (spike SP1). Only that entry's saved delay is excused; its type, position, priority and list position are compared like every other entry, and every other `fluid_ticks` difference fails | Random on both servers; permanent |
| disk | `ticks.block.random_delay` | M9b D3: fire and soul fire (30–39, drawn again in each of its ticks), coral (60–99), frosted ice (60–120 when placed, 20–40 from its own tick) and eyeblossom cascade (5–46) ticks take their delay from the unseeded level random on both servers. Two such entries of the same type, position and priority whose saved delays differ are excused when both delays lie between 0 and the type's longest delay (a saved delay is what is left of the drawn one); a chunk's `block_ticks` list holding such an entry is compared as a multiset, since different draws reorder the saved queue. Every other `block_ticks` difference fails (`ticks.block`) | Random on both servers; permanent |
| disk | `light.unknown` | With `[light] write-trusted` turned off (`--no-write-trusted`; on by default since the M7+M8 close), Plank writes the light it computed without Starlight states (no `isLightOn` / `starlight.light_version`), so its own Anvil worlds carry no trusted light and Paper relights such chunks on load (`run --plank-anvil --no-write-trusted`). Blocks, biomes and heightmaps are equal | Only with write-trusted off |
