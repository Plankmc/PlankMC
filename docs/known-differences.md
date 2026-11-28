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
| Join sequence | Also sends server data, chunk cache radius, simulation distance, post effects, entity data, advancements, health, experience and attributes, and the level info a second time after the tab list; `commands` comes after the whole join sequence (Paper builds the tree on its asynchronous command pool and hands it back to the main thread, so whether it precedes the first tick's packets depends on that pool) | Login, difficulty, abilities, held slot, `update_recipes`, permission level followed at once by `commands` (vanilla's position, as for `/op`), recipe book settings and contents, level info, game event 13, ticking state/step, chunk center, window 0 contents (Paper's state ids 1–2), position, join message, tab list, window 0 contents again (3–4); the `crafting_table` unlock on the first tick | Recipes, the recipe book and the inventory arrived with M7; since M10 the join also sends the player's attributes, effects, synched living data, `set_health` (forced by Paper's sentinels) and `set_experience` from the loaded state; the rest as features land (advancements later); `commands` intentional (Paper's position is a side effect of its asynchronous tree building) |
| `login.levels` | All enabled dimensions (overworld, nether, end) | Overworld only (the same as Paper with the nether and the end disabled). A player saved in another dimension joins the overworld at the same coordinates | Until more dimensions exist |
| Online mode | Session auth through authlib (endpoint discovery, `hasJoined`, skins) | The same flow in `plank-auth`: RSA-1024 key per start, AES-128-CFB8, `hasJoined` through the discovered services host (override with Plank's discovery setting, like `minecraft.api.discovery.host`), skins from the `textures` property | Equivalent |
| `hasJoined` on a dropped connection | The JVM's HTTP client silently retries an idempotent GET once, so a services host that closes the connection sees two requests | One request; both kick with `multiplayer.disconnect.authservers_down` | Equivalent outcome |
| `Internal Exception` kick texts | `disconnect.genericReason` with the Java exception (`Internal Exception: io.netty...`, `java.lang.IllegalStateException: ...`) | The same key with a short Plank text (`Internal Exception: Protocol error`, `Internal Exception: Invalid player name`) | Intentional (no Java class names) |
| BungeeCord forwarded address | A hostname is accepted (`abc/<unresolved>`), and properties seen for the UUID in an earlier login are reused when the host carries none | The address must be an IP literal (otherwise `disconnect.genericReason`); properties come only from the forwarded host | Intentional (IP bans and logs always see an address) |
| Movement validation | Vanilla + Paper checks: the server replays each move ("moved wrongly", clipping into blocks), resends the supporting block after a correction, and backs a sneaking player off ledges | Since M10 the same replay in Paper's order: catch-up travel, the speed check widened by the server-side velocity (knockback, explosions, jumps), the server move of the pose's box with step-up and stuck speed, "moved wrongly" (a lateral shortfall above 0.0625, logged), Paper's new-collision clip check, the rejection teleport; the flying kick with real collision shapes and the pose's box, counting only after the first move off the ground (blocks in unloaded chunks skipped, as in Paper); players push each other. The supporting-block resend and the sneaking edge back-off are not ported | Later |
| Game rules | Every rule is simulated | Every rule is stored, typed, settable with `/gamerule` and saved; `send_command_feedback`, `log_admin_commands`, `reduced_debug_info`, `advance_time`, `advance_weather`, `limited_crafting`, `block_drops`, `max_block_modifications`, since M9 `random_tick_speed`, `water_source_conversion` and `lava_source_conversion`, since M9b `fire_spread_radius_around_player`, `max_snow_accumulation_height` and `spread_vines`, and since M10 `entity_drops`, `mob_griefing`, `tnt_explodes`, `tnt_explosion_drop_decay`, `block_explosion_drop_decay`, `fall_damage`, `fire_damage`, `drowning_damage`, `freeze_damage`, `natural_health_regeneration`, `keep_inventory`, `show_death_messages`, `immediate_respawn`, `pvp`, `respawn_radius` and `mob_drops` take effect. `player_movement_check`, `elytra_movement_check`, `locator_bar` and `spawn_*` are still hard-coded to their defaults, and rules for systems Plank lacks have no effect | Later milestones |
| Spigot/Paper settings | `spigot.yml`, `paper-*.yml` (tracking range, movement thresholds, chat spam, spam and packet limiters, item obfuscation) | Paper's defaults are compiled in (tracking range, the `use_item_on`/`use_item` spam limiter, the `place_recipe` limit, the sanitising of items shown to other players, and since M9 `water-over-lava-flow-speed` 5, `redstone-implementation` VANILLA, `allow-piston-duplication` false, `allow-permanent-block-break-exploits` false, `disable-ice-and-snow` false, and since M9b every Spigot `growth.*-modifier` 100, `max-growth-height` 3 for cactus and sugar cane and 11/16 for bamboo, the `grass-spread`, `wet-farmland` and `dry-farmland` tick rates 1, `fire-tick-delay` 30, frosted ice on with a 20–40 tick delay, `hopper.cooldown-when-full` true, `hopper.ignore-occluding-blocks` false, `ticks-per.hopper-transfer` 8, `ticks-per.hopper-check` 1, `hopper-amount` 1, and since M10 the entity activation ranges, the Spigot tracking ranges, `item-despawn-rate` 6000, the item and experience merge radii, `max-tnt-per-tick` 100, the `hunger.*` costs, `client-interaction-leniency-distance` 3.0, `disable-player-crits` false, `allow-player-cramming-damage` false, `max-entity-collisions` 8, void damage 4.0 at −64, the falling-block, TNT and explosion settings at their defaults, ...; [Entities, living players and combat](#entities-living-players-and-combat)); no Spigot or Paper file is read. `server.properties` supplies `allow-flight`, `spawn-protection` and `max-chained-neighbor-updates`; `plank.toml [ticks]` supplies Paper's `max-block-ticks` and `max-fluid-ticks` (default 65 536 each) | Until a Plank config file needs them |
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
| Available commands | Every vanilla command plus Bukkit/Paper commands (`version`, `plugins`, `paper`, `tps`, ...) | 37 vanilla commands: `help`, `list`, `kick`, `ban`, `ban-ip`, `pardon`, `pardon-ip`, `banlist`, `op`, `deop`, `whitelist`, `stop`, `save-all`, `save-on`, `save-off`, `transfer`, `say`, `me`, `msg`/`tell`/`w`, `teleport`/`tp`, `gamemode`, `defaultgamemode`, `title`, `tellraw`, `difficulty`, `time`, `weather`, `gamerule`, `seed`, `setworldspawn`, `tick`, `version` (vanilla's), since M7 `give`, `clear`, `setblock`, `fill`, `recipe`, and since M10 `summon`, `kill`, `damage`, `effect`, `spawnpoint`, `experience`/`xp`, `attribute` (44 in all; `teleport` also moves entities). Others are unknown commands | Later milestones (`execute`, `item`, `data`, scoreboard) |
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
| Block behaviour families | Every block class places, updates and survives by its own rules | Tier-1 families follow vanilla (stairs, slabs, doors, trapdoors, beds, fences, gates, walls, panes, torches, signs, banners, skulls, ladders, buttons, lanterns, chests, plants on their soil, leaves, counters such as candles and snow layers, falling blocks, ...), and so do the tier-2 families (multiface sheets and vines, huge mushroom blocks, chorus, scaffolding, campfires, lecterns, bells, tripwire connections, mangrove roots, farmland and paths, sugar cane, cactus, cocoa), the axe, hoe and shovel transformations, which read the `block_transformer` registry, since M9 the redstone components, pistons, liquids, bubble columns and water plants, and since M9b the growing plants (cave, twisting and weeping vines, bamboo and its sapling, small dripleaf, attached stems, pitcher crops, propagules, hanging moss, mossy carpet, shelf mushrooms), rails, fire, soul fire and nether portals, the daylight detector, pointed dripstone and sulfur spikes, and shelves, and since M10 big dripleaf and its stem, falling blocks, TNT, cake and candle cake, pressure plates and tripwire. `DEFERRED` lists the rest with their milestone, and they place their default state: detector rails (with vehicles, M11 or later); sculk sensors, sculk shriekers and potent sulfur (M11) | M11 (`DEFERRED`) |
| Tier-2 block details | Scaffolding items build at the end of the column; copper chests of different weathering pair when placed; tripwires arm; using a chiseled bookshelf, cake, bed, cauldron, decorated pot or vault does what the block does | A scaffolding item clicked on scaffolding places next to the clicked face; copper chests pair at placement only with the same block; tripwires arm since M10 but shears do not disarm them; chiseled bookshelves, cauldrons, decorated pots and vaults do not consume the click (cake is eaten and beds set the spawn since M10); tilling rooted dirt drops hanging roots from a hand-written stand-in for its loot table, ignoring `block_drops`; command, structure and jigsaw blocks consume a creative operator's click but send no block entity data for the screen. Campfires, lecterns, composters, jukeboxes and shelves work since M9b | Later |
| Placement obstruction | Any entity with a collision box blocks a placement | Only players. Primed TNT and falling blocks (simulated since M10) do not block yet, and stored mobs, armor stands, minecarts, boats and end crystals are not simulated (item entities never block, as in vanilla) | Later (TNT, falling blocks); M11 |
| Infested blocks | Infested blocks spawn silverfish when broken or blown up | Broken like their plain block; no silverfish. Ores, spawners and sculk blocks drop experience since M10 (sculk's values wait for M11) | M11 |
| Digging and status effects | Haste, Mining Fatigue and Conduit Power change the dig speed | The effects exist since M10 (and change swing durations), but digging still takes its speed from the tool, Efficiency, the attributes' defaults, water and the ground | Later |
| Enchantment effects | Every effect applies | Since M10 a data-driven evaluator reads every enchantment ([Entities, living players and combat](#entities-living-players-and-combat)): damage, protection, immunity, knockback, Breach, attribute modifiers per slot, Fire Aspect, Thorns, Unbreaking, Mending, Frost Walker, Soul Speed, Respiration, Feather Falling, Binding and Vanishing; Efficiency and the loot conditions and functions (Silk Touch, Fortune) as before. Since M10b the projectile, crossbow, trident and mace effects apply (Power, Punch, Flame, Infinity, Multishot, Piercing, Quick Charge, Loyalty, Riptide, Impaling, Density, Breach, Wind Burst, Lunge); Channeling waits for lightning and Thorns does not fire for a hit through the player port (see Entities below); `run_function` and `summon_entity` do nothing | M11 (lightning, mobs) |
| Menus outside M7 | Anvils, grindstones, stonecutters, smithing tables, looms, enchanting tables, cartography tables and beacons open their menus; villagers and wandering traders trade | Using one of these blocks consumes the click without opening a menu (its block entity is untouched); there are no merchants. The crafter opens its menu since M9; furnaces, smokers, blast furnaces, brewing stands and lecterns open theirs since M9b | Later (merchants with mobs, M11) |
| Loot-table containers | Opening a container with a pending `LootTable` rolls the loot into it first; breaking it in survival rolls it and drops it; a comparator reading it rolls it too | Cannot be opened (nothing is sent, the key stays). Survival breaking is refused like a cancelled break: the block stays and is resent to the player (with its block entity data when the type has an update packet; `blocks_differential` pins it); creative breaking removes it without its loot. A comparator reads the fill of the contents as saved, without rolling the loot | Until chest loot can be rolled (structures exist since M12; `exploration_map` still needs their locating) |
| Blocked chests | A chest does not open under a redstone conductor or a sitting cat | The conductor test uses the probed `isRedstoneConductor` flag since M9; there are no cats | M11 (cats) |

## Ticks, fluids and redstone

Scheduled ticks, block events, random ticks, water and lava, redstone and pistons (M9,
[ADR 0017](adr/0017-scheduled-ticks-and-tick-phases.md),
[ADR 0018](adr/0018-fluids-redstone-and-live-block-entities.md)). Paper with its default
configuration is the oracle; the tick, fluid and redstone differential suites pin the rows they
can observe in `KNOWN_TICKS`, `KNOWN_FLUIDS` and `KNOWN_REDSTONE` ([testing](testing.md#ticks-fluids-and-redstone-m9)).
What M9b changed in these tables is listed under
[Growth, fire and ticking block entities](#growth-fire-and-ticking-block-entities), and what M10
changed under [Entities, living players and combat](#entities-living-players-and-combat).

### What comes later

| Area | Paper | Plank | Status |
|---|---|---|---|
| Block entities that tick | Bells (the shake that reveals raiders), beacons, conduits, spawners, trial spawners, vaults, sculk blocks, beehives and the creaking heart tick | None of these tick. Since M9b moving pistons, crafters, furnaces, smokers, blast furnaces, brewing stands, campfires, hoppers, daylight detectors, jukeboxes, end gateways and shulker boxes do ([Growth, fire and ticking block entities](#growth-fire-and-ticking-block-entities)) | Later (beacons and conduits), M11 |
| Entity redstone | Pressure plates, tripwire hooks (an entity on the string), targets hit by projectiles, arrows on buttons, lightning rods, detector rails and sculk sensors give power; comparators read item frames and creaking hearts | Since M10 pressure plates (wooden, stone, light and heavy weighted) and tripwire give power and redstone ore lights under steps. Since M10b targets give power from the hit point and every button but stone and polished blackstone stays pressed while an arrow or trident overlaps it; lightning rods for lightning; detector rails for vehicles; comparators read 0 from item frames (shown as stored) and creaking hearts | M11 or later (lightning, vehicles), M11 (sculk, creaking, frames) |
| Entity side effects | Pistons push and drag entities; farmland and paths turning to dirt and growing snow layers push players up; bubble columns and flowing water move entities; an opening shulker box lid pushes entities; cactus, sweet berry bushes, fire, campfires and magma blocks hurt entities; entities trample farmland and turtle eggs; Frost Walker makes frosted ice; lightning sets fires; nether portals carry entities and spawn zombified piglins; end gateways teleport entities | Since M10 these blocks move, hurt or are trampled by items, orbs, falling blocks, primed TNT and players, except: pistons, shulker lids and push-up do not move players on the server yet ([Players moved by blocks](#entities-living-players-and-combat)); static entities (frames, paintings, armor stands, vehicles, crystals) are never pushed; the composter's push-up does nothing (its collision shape is constant in 26.3's data); lightning never strikes, portals and end gateways only stand (a portal's random tick does nothing; a gateway sends its beam) | M11 or later (lightning, portals, other dimensions) |
| Dispensers | Every dispense behaviour, those that spawn or equip entities included | Since M10 a dispenser primes TNT in front with flint and steel and dispenses TNT as primed TNT. Since M10b a dispenser shoots the 13 projectile items (arrows, tipped and spectral arrows, snowballs, eggs, experience bottles, splash and lingering potions, fire charges, wind charges, firework rockets and the others vanilla lists) with vanilla's positions, powers and spread, the entity before its level events. Behaviours that would spawn a mob or a vehicle do nothing (no item used, no level event): spawn eggs, armour stands, mob buckets and minecarts where vanilla would place them (where vanilla drops them, they are dropped). With no entity to find, equippable items and chests are dropped, shears (except on a full beehive) and brushes fail, and carved pumpkins and wither skeleton skulls fail instead of completing a golem or a wither. Bees stay in a beehive harvested with shears. Bone meal works since M9b | M11 (mobs, armour stands, vehicles) |
| Droppers and crafters filling containers | Insert into every container block in front (chiseled bookshelves, decorated pots, jukeboxes and shelves included) and into container entities (minecarts with chests or hoppers, chest boats) | Insert into chests of every kind, barrels, shulker boxes, dispensers, droppers, hoppers and crafters, and since M9b into furnaces, smokers, blast furnaces, brewing stands, composters and jukeboxes (one playable disc into an empty jukebox), with the receiving hopper's transfer cooldown; in front of any other block the item is dropped. No container entities | Later (the other blocks), M11 or later (container entities, with vehicles) |
| Mob buckets | A bucket of fish, an axolotl, a tadpole or a sulfur cube pours its water and releases the mob | Using one does nothing; dispensers ignore them | M11 |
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
| Trees and features | Saplings and planted mangrove propagules grow into trees, mushrooms into huge mushrooms; bone meal grows trees, huge mushrooms, fungi, azalea trees and the vegetation of moss blocks, grass blocks and nylium | The same since M12, through the world-generation features under Paper's tree capture (bee nests get their bees after it). A planted huge fungus empties the plants in its way without dropping them or sending the break event; under bone meal the pale moss carpet's topper sides draw from a separate random stream; a feature reads chunks that are not loaded as air and writes nothing beyond the chunks next to its origin's | Minor |
| Mob-hatching blocks | Turtle eggs hatch turtles, sniffer eggs a sniffer, frogspawn tadpoles and dried ghasts a ghastling, with their hatch sounds | The stages run and the hatch step keeps the block, so nothing is lost from saves: turtle eggs crack to hatch 2 and stay there (rolling again on each random tick), sniffer eggs and frogspawn re-schedule their hatch tick, dried ghasts keep running their hydration; no hatch sound, no level event 2001, no mob | M11; pinned in `differential_growth` (turtle eggs) |
| Hoppers | Pick up item entities, move items to and from minecarts with chests or hoppers and chest boats, and reach chiseled bookshelves, decorated pots, jukeboxes and shelves | Move items between every container block of "Droppers and crafters filling containers" (the composter included) with Paper's hopper settings fixed at their defaults, and since M10 pick up item entities (the active and the passive pull through one cooldown, as in Paper); no container entities; chiseled bookshelves, decorated pots, lecterns and shelves count as no container; a jukebox takes one playable disc when it is empty, and a hopper below pulls the disc back out | M11 or later (container entities, with vehicles); later (the other blocks) |
| Jukeboxes | A playing jukebox sends note particles and `jukebox_play` game events every 20 ticks; a jukebox block entity removed (the block broken or its chunk unloaded) sends level event 1011 | Neither the particles nor the game events. A removed jukebox stops a playing song and drops its disc, and its block entity's removal sends 1011, so a playing jukebox broken sends 1011 twice, as read from the sources (not captured against Paper); a jukebox whose chunk unloads sends no 1011 | Later |
| Detector rails | Detector rails give power under a minecart | Placed in their default state and inert; they count as rails for their neighbours (shapes and removal updates). Big dripleaf tilts under entities since M10 and under projectiles since M10b (the leaf-to-stem conversion and the support loss are not routed yet) | M11 or later (vehicles); later (dripleaf details) |
| Copper chests weathering | A copper chest does not weather while a player within its viewing box has it open | A copper chest does not weather while any player has it open, wherever the player is | Later |
| Game events | Block changes, item uses, a playing jukebox and other actions emit game events that sculk sensors, wardens and allays hear | No game event is emitted | M11 (sculk) |

### Deliberate and measured differences

| Area | Paper | Plank | Status |
|---|---|---|---|
| Random delays | Fire (30–39), coral (60–99), frosted ice (60–120 when placed, then 20–40) and eyeblossom cascade tick delays are drawn from the level random | The same draws from Plank's own level random | Equivalent (random either way); the suites and the world lab compare these saved delays by window (M9b D3) |
| Ticker order at load | Block entities loaded with a chunk join the ticker list in the iteration order of the chunk's fastutil hash map, filled in the order of the saved `block_entities` list (spike S1b) | The same order, rebuilt from the positions: exact for chunks Paper saved; for chunks Plank saved (block entities in (y, z, x) order) only positions that collide in the map can come out in another order | Equivalent (M9b D24) |
| Growth randomness | Random ticks, scheduled ticks, placement and loot draw from unseeded randoms | The same algorithms and draw order, seeded from the clock; Paper's growth rolls are drawn in Paper's form with every growth modifier at 100 | Equivalent (random either way); suites compare end states, invariants and rates (M9b D3) |

## Entities, living players and combat

The entity store and its physics, item entities, experience orbs, falling blocks, primed TNT and
explosions, entity redstone, static entities, the living player (health, damage, effects, food,
item use, experience, death and respawn), melee combat and the player's movement physics (M10,
[ADR 0020](adr/0020-entities-living-and-damage.md)). Paper with its default configuration is
the oracle, and Paper's and Spigot's settings are named constants at their defaults. Explosion
shapes, chain fuses, item scatter, orb motion and anvil chipping draw from unseeded randoms on
both servers, so the suites compare them structurally or statistically
([testing](testing.md#entities-living-players-and-combat-m10)); the entity, living and combat
suites pin what they observe in `KNOWN_ENTITIES`, `KNOWN_LIVING` and `KNOWN_COMBAT`.

M10b ([ADR 0021](adr/0021-projectiles-and-the-player-port.md)) closed the rows "Projectiles", "Shields, the mace and spears", "Elytra" (gliding, wear and `fly_into_wall`: Paper does deal it to players, so there is no difference), "Knocked-back players" (the server-side travel and its step sounds), and the projectile parts of "Entity redstone", "Dispensers", "Enchantment effects", "Detector rails" and "Entities" above. Spread and crit randomness is compared statistically like the other entity randoms.

M10 removed these rows from the tables above: "Flying kick: first floating move", "Flying kick:
partial blocks and poses", "Velocity in the speed check" and "Entity pushing" ("Movement
validation" keeps only the supporting-block resend and the sneaking back-off), "Scheduled ticks"
(falling blocks fall), "Falling blocks", "TNT", "TNT and fire", "Furnace experience", "Equipped
item attributes", "Item entity physics", "Item entity randomness" (now "Entity random" below) and
"Arm swings" (swings take the held item's animation). "Experience and infested blocks" kept only
its infested part, "Detector rails and big dripleaf" its detector rails, and "Hoppers" lost item
entities; "Entity redstone", "Entity side effects", "Dispensers", "Block behaviour families",
"Tier-2 block details", "Enchantment effects", "Digging and status effects", "Game rules",
"Spigot/Paper settings", "Join sequence", "Entities" and the command list lost their M10 parts.

### What comes later

| Area | Paper | Plank | Status |
|---|---|---|---|
| Mob-dependent projectile outcomes | Eggs hatch chicks, pearls spawn endermites, snowballs hurt blazes, mobs shoot, breezes and endermen deflect or dodge, ghasts throw large fireballs | None of it: eggs never hatch, pearls never spawn endermites (the roll is still drawn), snowballs do nothing to blazes, nothing shoots, and large fireballs only come from `/summon`; beehives and creaking hearts ignore `trigger` explosions | M11 |
| Fishing and Channeling | Bobbers hook things; Channeling summons lightning | Not simulated | M11 or later |
| Advancements from projectiles | Paper announces `story.deflect_arrow` and the like in chat | No chat line (no advancements) | Until advancements exist |
| Spawn protection and default game mode in projectile rules | Block-breaking and interaction checks of projectiles (chorus flowers, decorated pots, dripstone) read the world's spawn protection and default game mode | The checks take both as parameters, which the callers fill with no protection and survival: they are not domain facts yet | Later |
| Projectile hits through the player port | A hit's post-attack effects run for the victim's gear (Thorns) and Punch is reduced by knockback resistance | The port applies the hurt, the knockback direction and the weapon's ignite only: no Thorns for a projectile hit, and Punch ignores knockback resistance | Later |
| Small fireballs and Wind Burst | Small fireballs are not redirectable; a Wind Burst fires at the smash | Small fireballs are not redirectable, as vanilla's tag; Wind Burst is decoded at the smash and fired at the attacker's next living tick (before the travel), sets no impulse context (vanilla's explosion has no source entity), so the pushed players' first motion differs by one travel tick (pinned in `differential_combat`, `WIND_BURST_MOTION`) | Later |
| Riptide, rockets and the spin attack | The client moves the player; the spin hit uses the full attack formula | The client moves the player on both servers; Plank also applies the push and the lift to its server-side motion (so the spin travels in water and the other players hear its `entity.player.swim` sounds) and sends the flags, pose and sounds; the spin attack hits with a plain 8 damage (no strength scale, crits, knockback or motion changes). A rocket's boost is not applied to a glider's server-side motion; the gliding box (0.6 x 0.6), its eye height, the `elytra_glide` game event and the impulse reset while gliding are not modelled; `FallFlying` is not saved | Later |
| Projectile details | An arrow takes its item's custom name; a thrown projectile's first tick is pushed by a bubble column; sleeping owners are handled; instant harm potions use `indirect_magic` | None of these | Later |
| Projectile randomness | Spreads, the crit bonus, firework lifetime and hit-sound pitches draw from the unseeded entity random | The same draws from Plank's random; the suites compare them statistically | Equivalent (random either way) |
| Real-time races pinned in tests | The spear charge's last step sound against the kinetic hit, the Q3 arrow landing in a `/damage` tick and the death orb total (55 to 70: orbs merge at random) vary from run to run; an attack and a shield release in one socket write run in either order | Plank is deterministic here; the tests use optional pins (`Fix::MayVary`, `Expect::Between`) and a 100 ms wait. Not ported: swim sounds of a player's accepted moves (the server-side travel plays them) and amethyst step sounds; on a slow host Plank can drop one group of 800 anvil landing events (level event 1031) | Equivalent |
| Vehicles | Minecarts and boats move, ride, take damage, collide and float; detector rails give power under minecarts; hoppers use minecarts with chests or hoppers and chest boats | Minecarts, boats and chest boats are shown and saved as stored: they never move, take damage, carry riders or collide (`Entity.move` has no entity colliders); detector rails stay inert; hoppers ignore container entities | M11 or later |
| Static entities | Item frames, paintings and armor stands can be broken, rotated, filled and posed; comparators read frames; end crystals explode; armor stands fall; explosions and pistons move or break them | Shown and saved as stored and never ticked (no armor stand gravity, no idle moves; a minecart's position is synced every 3 ticks where Paper syncs it every tick). An attack on an armor stand wobbles it (entity event 32 and the attack sound) but never breaks it, and sweeps do not wobble stands; attacks on other static entities are accepted silently; interact passes, so armor stand slots are not taken or filled; comparators read 0 from frames; end crystals do not explode; explosions neither hurt nor push static entities and pistons do not push them. A summoned frame keeps the command's position. Display, marker and interaction entities are kept and not sent | M11 |
| Lightning | Weather strikes, Channeling and lightning rods summon lightning bolts that set fires and hurt (`lightning_bolt`) | No lightning bolts | M11 or later |
| Fishing | Fishing rods cast bobbers that hook items and entities | Fishing rods do nothing | M11 or later |
| Mobs | Mobs, their drops, explosions and attacks; effects and enchantments that involve them | No mobs: oozing and infested spawn nothing, bad omen, raid omen, trial omen and hero of the village only exist as effects, instant health and damage never invert for undead, Smite, Bane of Arthropods and Impaling never match, `on_mob_hurt` effect hooks do nothing; no mob drops, mob explosions or mob damage sources; sculk blocks' experience values wait for their blocks | M11 |
| Sleeping | Beds let players sleep and skip the night | Using a bed sets the spawn point (`block.minecraft.set_spawn`) and the sleep attempt is then refused with vanilla's reason messages; no night skip | Later |
| Dimensions | Portals and end gateways carry entities; respawn anchors work in the nether | One dimension: no portal travel or gateway teleport. A respawn anchor charges with glowstone and, charged, explodes when used outside the nether; it is never a respawn point there. The nether path (charge consumed, deplete sound) is coded but cannot be compared (throwaway servers have no nether) | Later |
| Statistics and advancements | Damage, kills, deaths, pickups, item uses and the related advancement triggers are recorded | The award hooks sit at vanilla's call sites with the statistic or trigger id and do nothing | Until statistics and advancements exist |
| Commands | `/data get entity`; `/attribute` suggests a modifier's ids; enchantments run `run_function` and `summon_entity` | No `/data` (tests read Plank's state in process and Paper's through `tellraw`); `/attribute` suggests no modifier ids; `run_function` and `summon_entity` do nothing | Later |
| Item use details | The goat horn and the spyglass play their uses; eating sends particles; trackers get the eater's `set_equipment` when a use starts; the ominous bottle applies its effect and potion durations scale with their item | The goat horn, the spyglass and the ominous bottle are not usable; no eating particles; potion durations are not scaled | Later |
| Damage details | A lava hurt refused by the cooldown plays no burn sound; landing sends block particles; the world border hurts players outside it | A refused lava hurt still plays `entity.generic.burn` (a player's contact hurt counts as accepted when it is requested); no world-border damage; bubble columns draw no particles and honey plays no landing sound | Later |
| Death and respawn details | An obstructed forced spawn point respawns at the world spawn without `game_event 0`; the respawn burst includes the chunk cache radius and simulation distance; the world-spawn fuzz checks the surface | An obstructed forced point also sends `game_event 0`; the spawn configuration is kept after a missing-point respawn; the world-spawn fuzz uses a simplified surface check; glowstone in the off hand with a busy main hand explodes a charged anchor | Later |
| Explosion details | Explosion loot draws from the loot table's random sequence; blasts run `spawnAfterBreak` (ore experience, silverfish); Blast Protection reduces a player's knockback; a reloaded TNT keeps its owner; `tnt_explodes false` shows `block.minecraft.tnt.disabled` | Explosion loot draws from the level random; `spawnAfterBreak` is not run for blasts; Blast Protection's knockback resistance counts as 0 for players; a reloaded TNT loses its owner; the "TNT disabled" message is not shown (the TNT stays) | Later |
| Falling block details | Concrete powder's water check traces collision shapes; the dragon egg's teleport respects the world border | The concrete powder trace uses outline shapes; the dragon egg ignores the world border | Later |
| Experience details | Loaded and summoned orbs resend their value with their first tracker update; a player file without `XpSeed` gets a random seed | Loaded and summoned orbs do not resend their value; `XpSeed` stays 0 when absent | Later |
| Combat details | Attacks reset the idle timer; `spectator_action` spectates the target; interact uses its location; a victim's trackers get the restored motion at the next tracker pass; a weapon worn by a hit re-sends `attack_speed` | No idle timer to reset; the spectator camera only sends `set_camera`; interact's location is ignored (armor stand slots wait for M11); an explosion's push does not send the restored motion to trackers; a weapon whose only change is its damage does not re-send `attack_speed` | Later |
| Effect details | The particle list (living data index 10) is sent when it changes; the hunger effect adds no exhaustion to creative players | The particle list counts as changed whenever it is recomputed (not verified against Paper); the hunger effect adds exhaustion in creative too | Later |
| Lever click and primed TNT | A lever powering TNT plays its click after the primed TNT spawns | The click comes first: the world's and the entities' outboxes are flushed one after the other, not in push order. Pinned in `differential_entities` | Later |
| Tripwire and dripleaf details | Shears disarm a tripwire; a big dripleaf converts leaf to stem and drops when it loses support | Shears do not disarm; the dripleaf conversion and support loss are not routed | Later |

### Deliberate and measured differences

| Area | Paper | Plank | Status |
|---|---|---|---|
| Paper and Spigot settings | `paper-*.yml` and `spigot.yml`: entity activation range, tracking ranges, despawn and merge radii, TNT per tick, hunger costs, interaction leniency, crits, sprint interruption, cramming, void damage, explosion and falling-block settings | Fixed at Paper's defaults, each a named constant citing its setting (design D2): activation ranges misc 16, animals 32, monsters 32, raiders 64, water 16, villagers 32, flying monsters 32; tracking ranges players 128, animals and monsters 96, misc 96, display 128, other 64; `item-despawn-rate` 6000; `merge-radius.item` 0.5, `merge-radius.exp` −1; `max-tnt-per-tick` 100; `hunger.*` jump-walk 0.05, jump-sprint 0.2, combat 0.1, regen 6.0, swim 0.01, sprint 0.1; no player cramming damage; `max-entity-collisions` 8; void damage 4.0 at −64; every falling-block, TNT and explosion option off | Until a Plank config needs them |
| Entity random | One random source shared by the level's entities; entity UUIDs drawn from it | The same shared entity random, Paper's model (item yaw and bob, merge push-out, splash pitch, orb motion, TNT launch, anvil chipping, voice pitch, knockback fallback, Unbreaking, ...); UUIDs are version 4 from the operating system's random, never drawn from it | Equivalent (random either way) |
| Random sequences | Explosion rays and shuffles, chain fuses, orb motion, item scatter, anvil chipping and drop decay draw from unseeded randoms | The same algorithms and draw order from Plank's own randoms | Equivalent; suites compare them structurally or statistically (D3) |
| Anvil chipping over a fall | Chips with probability 0.05 + 0.05 × the blocks fallen (spike S7 could not tell 4 from 3 counted blocks over a 5-block fall) | Counts the blocks from the fall distance at landing; pinned in process and checked statistically against Paper by the entity suite | Measured |
| Teams | Scoreboard teams decide friendly fire, alliances and who sees death messages | Everyone is teamless: `pvp` alone decides whether players hurt each other, nobody is allied, death messages go to everyone; no scoreboard criteria | Until scoreboards exist |
| Player tick order | Players tick in the level's entity list, among the other entities | Players' cooldown countdowns run at the start of the entity phase, so an entity loaded before a player's join ticks before that player's countdown where vanilla's list order may differ; the rest of the player's living tick runs after the block-entity tickers, in connection order (design D8) | Intentional |
| Attribute order | `update_attributes` lists dirty attributes in the iteration order of a hash set, which changes from one start to the next | Dirty syncable attributes in `minecraft:attribute` registry order; each modifier list keeps its order | Equivalent; suites compare each packet's attributes as a set |
| Effect order | A player's effects tick in hash-map order, which changes across restarts | Insertion order | Equivalent; suites never compare the same-tick order of two effects |
| Enchantment order | Enchantments on a stack are visited in hash order | `minecraft:enchantment` registry order; `random_chance` requirements and random effect values share one random | Equivalent |
| Tracker order | Moonrise's per-chunk order of tracked entities | Entity id order | Equivalent; suites compare entity movement through NBT, never packet by packet |
| `can_see_sky` in enchantment requirements | The sky can be seen from the position | Sky light 15 at the position | Equivalent for the vanilla enchantments |
| Activation range and spectators | Spectators do not keep entities active | Spectators count as players for activation | Later | (M7, [ADR 0014](adr/0014-items-and-game-domain.md)).

| Area | Paper | Plank | Status |
|---|---|---|---|
| Undecodable stacks | Every vanilla stack decodes; vanilla drops a saved entry it cannot read and loses it at the next save | A stack Plank cannot decode stays in its slot as a locked stack: written back unchanged, shown to the client as the bare item (id and count, or an empty slot for an unknown id), and every click, quick move, swap, creative set, drop or pick touching it is refused with a resync. Logged once per holder per load. An item entity whose `Item` cannot be decoded is kept as an opaque entity (saved, not sent) | Intentional (never lose data) |
| Item sub-predicates in `can_place_on` / `can_break` | Exact component matchers and every partial item sub-predicate (`DataComponentPredicate` types) | Exact component matchers only; a stack whose adventure predicate uses a sub-predicate loads as a locked stack | Later |
| Inline dialogs in text | A `show_dialog` click event with an inline dialog hashes through the dialog's schema | Inline dialogs are kept as their NBT tree, so their hash can differ from the client's; the server then resends the slot and the client heals. References to registered dialogs (the usual form) are exact | Later (dialog schema) |
| Holder-set tags in components | A tag missing from its registry is refused | Tags are not checked against the registry's tags (not every registry's tags are available offline); an unknown tag is kept and matches nothing | Later |
| Text key order in item NBT | Multi-key text compounds inside components (a styled `custom_name`) are written in hash order (`bold, color, text`) | Written in vanilla's field order (`text, color, bold`) | Equivalent (bytes only: hashes sort map entries and tests compare compounds as maps) |
| Bundles | Bundles have their own click rules and `bundle_item_selected` | A bundle behaves like any other item in clicks (the client's prediction is corrected by the resync); `bundle_item_selected` is ignored | Later |
| Item sanitising settings | The sanitising of stacks shown to other players is configurable | Paper's default always applies (a `container` sent empty, bundle fullness as paper stacks, one charged projectile) | Until a Plank config needs it |
| Saved item entities | Paper adds its own `Paper.*` and `Bukkit.*` keys | A new item is saved with vanilla's key set; a loaded item keeps every key it had. Since M10 the same holds for experience orbs, falling blocks and primed TNT | Intentional (Plank is not Paper) |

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
| `InhabitedTime` | Grows while players are near | Frozen at the loaded value (a replaced proto's value is carried over) | Until local difficulty matters (M11) |
| Noise (non-flat) worlds | Generates missing chunks | The overworld's vanilla noise settings generate bit for bit from the seed (biomes, terrain, surfaces, carvers, decoration); worlds with other noise settings and every nether or end chunk are served as empty air chunks and never saved | Nether and end generation (later) |
| Noise world decoration order | Decoration follows Paper's scheduling, so two Paper worlds of one seed differ in about 80,000 blocks over 81 chunks | Deterministic, in vanilla's order; the world lab compares normal worlds statistically (block counts per group, heightmaps), not block for block | Intentional (Paper is nondeterministic) |
| Biome climate sampling | Samples the climate as a volume | Samples the climate per point; the biomes themselves are exact | Later |
| Blending of old chunks | Blends new terrain into chunks of older versions | Not ported: chunks are generated as if no old chunk bordered them | Later |
| Structures in the nether and the end | Bastions, fortresses, nether fossils, end cities and nether ruined portals generate | Not generated: only the overworld uses the noise pipeline (every overworld structure type is generated and matches the 26.3 jar) | Nether and end generation (later) |
| Structure chest loot | A chest in a structure is filled with rolled loot | The container stores `LootTable` and `LootTableSeed` as vanilla does, and the loot is not rolled (see "Loot-table containers") | Until chest loot can be rolled |
| Structure mob details | Vindicators roll an axe enchantment by difficulty; the moon phase and the game time at generation shape some spawns; jockeys spawn; zombies, drowned and zombie villagers draw their reinforcement and knockback values from an unseeded per-entity random; camels carry the pose tick of the generation time | The axe roll assumes a non-hard difficulty; moon phase and game time at generation are assumed to be 0; jockeys are rolled but not spawned; the zombie family's per-entity values differ from vanilla's, which differ between vanilla runs too; kinds Plank cannot simulate yet stay stored in the chunk | Mobs (M11) for the simulated kinds; the rest intentional |
| Flat world features | Generates lakes, features and structures when the settings enable them | Generates layers and biome only, with one startup warning per ignored setting; structure starts stored in proto chunks are kept (the structure generators of M12 only run in noise worlds) | Later worldgen work |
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
| Players saved dead | A player whose file holds `Health ≤ 0` joins dead and gets the death screen | Placed at the spawn with full health at load; death and respawn in play follow Paper since M10 | Later |
| Player file with an unsupported `DataVersion` | Upgraded by the datafixer | The player joins at the spawn and the file is never written that session (warning on every join) | Intentional (no datafixer) |
| Unreadable player file (I/O error) | Logged, then the player joins as a new player | The join is refused with "Your player data could not be read; please try again later."; nothing is written or backed up | Intentional |
| Corrupt `.dat_old` | Not backed up | Backed up too (Plank's next save would rotate it away) | Intentional |
| `RootVehicle` | Respawns the vehicle at its saved position and remounts the player | The vehicle is kept; when the player's position changed, the vehicle's `Pos` follows it | M11 or later (vehicles) |
| When player data loads | During configuration, with a 7×7 chunk preload | After configuration (a problem kicks in the play state); no preload | Intentional |
| `force-gamemode` | Applied | Not read; `/defaultgamemode` changes only new players | Later |

## Block entities and entities

Block entity validation on load and the 750-per-chunk overflow into separate
`block_entity_data` packets are ported since M7, so their rows are gone.

| Area | Paper | Plank | Status |
|---|---|---|---|
| Entities | Loaded, simulated and sent | Players are tracked and sent (M4). Since M10 item entities, experience orbs, falling blocks and primed TNT are simulated, sent and saved in `entities/`; item frames, glow item frames, paintings, armor stands, minecarts, boats, end crystals and leash knots are sent and saved as stored, never ticked ([Entities, living players and combat](#entities-living-players-and-combat)). Since M10b the 13 projectile kinds and area effect clouds are simulated, sent and saved with vanilla's keys. Every other stored entity (mobs, displays, markers, interactions) is kept byte for byte in disk order, frozen and not sent | M11 (mobs) ([ADR 0010](adr/0010-entities-and-poi.md), [ADR 0020](adr/0020-entities-living-and-damage.md), [ADR 0021](adr/0021-projectiles-and-the-player-port.md)) |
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
