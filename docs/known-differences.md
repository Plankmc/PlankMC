# Known differences from Paper

Differences found by the differential tests (Paper `26.3-251-main@da964e3`) or by inspection.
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
| Game rules | Every rule is simulated | Every rule is stored, typed, settable with `/gamerule` and saved; `send_command_feedback`, `log_admin_commands`, `reduced_debug_info`, `advance_time`, `advance_weather`, `limited_crafting`, `block_drops` and `max_block_modifications` take effect. `player_movement_check`, `elytra_movement_check`, `locator_bar` and `spawn_*` are still hard-coded to their defaults, and rules for systems Plank lacks have no effect | Later milestones |
| Spigot/Paper settings | `spigot.yml`, `paper-*.yml` (tracking range, movement thresholds, chat spam, spam and packet limiters, item obfuscation) | Paper's defaults are compiled in (tracking range, the `use_item_on`/`use_item` spam limiter, the `place_recipe` limit, the sanitising of items shown to other players, ...); no Spigot or Paper file is read. `server.properties` supplies `allow-flight`, `spawn-protection` and `max-chained-neighbor-updates` | Until a Plank config file needs them |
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
| Redstone at placement | Doors, trapdoors, fence gates, rails and lamps read neighbour power when placed | Nothing reads power: they are placed closed and unpowered next to power. Trapped chests emit no signal | M9 |
| Scheduled ticks | Run: sand and gravel fall, fluids flow, coral dies, ... | Recorded per chunk and saved in vanilla's `block_ticks`/`fluid_ticks` form, after the loaded ones, but never run: floating sand stays, water and lava are static, coral never dies. Paper runs them when it opens the world | M9 |
| Neighbour updates | `neighborChanged` reacts (redstone, observers, rails, ...) | Shape updates run fully (fences connect, torches and door halves pop off); neighbour updates are queued in vanilla's order with Paper's `max-chained-neighbor-updates` cap and reach no block | M9 |
| Block behaviour families | Every block class places, updates and survives by its own rules | Tier-1 families follow vanilla (stairs, slabs, doors, trapdoors, beds, fences, gates, walls, panes, torches, signs, banners, skulls, ladders, buttons, lanterns, chests, plants on their soil, leaves, counters such as candles and snow layers, falling blocks, ...), and so do the tier-2 families (multiface sheets and vines, mushroom blocks, chorus, scaffolding, campfires, lecterns, bells, tripwire connections, mangrove roots, farmland and paths, sugar cane, cactus, cocoa) and the axe, hoe and shovel transformations, which read the `block_transformer` registry. Cave, twisting and weeping vines, bamboo, dripleaf, stems, pitcher crops, propagules, shelves, moss and the sulfur blocks are listed in `DEFERRED` and place their default state; redstone components, rails, pistons, fluids and fire do too | M9 (`DEFERRED`, redstone, rails, pistons, fluids, fire) |
| Tier-2 block details | Scaffolding items build at the end of the column; copper chests of different weathering pair when placed; campfires cook; lecterns take and give books; bells ring; tripwires arm; using a chiseled bookshelf, note block, repeater, cake, bed, jukebox, composter, cauldron, decorated pot, shelf or vault does what the block does | A scaffolding item clicked on scaffolding places next to the clicked face; copper chests pair at placement only with the same block; food on a campfire falls through to the item's own use; a lectern consumes the click and keeps its book state; bells and tripwires stay as placed; the listed blocks do not consume the click; tilling rooted dirt drops hanging roots from a hand-written stand-in for its loot table, ignoring `block_drops`; command, structure and jigsaw blocks consume a creative operator's click but send no block entity data for the screen | M9 and later |
| Placement obstruction | Any entity with a collision box blocks a placement | Only players; stored mobs are not loaded (item entities never block, as in vanilla) | M11 |
| Experience and infested blocks | Ores drop experience orbs; infested blocks spawn silverfish | Neither | M10/M11 |
| Digging and status effects | Haste, Mining Fatigue and Conduit Power change the dig speed | No status effects exist yet; the speed comes from the tool, Efficiency, the attributes' defaults, water and the ground | Later (effects) |
| Enchantment effects | Every effect applies | Efficiency (dig speed), Unbreaking (item damage) and the loot conditions and functions (Silk Touch, Fortune); explosion conditions in loot tables always pass (there are no explosions) | Later |
| Arm swings | `swing_animation` takes its type and duration from the held item's `swing_animation` component | Always the default swing (`WHACK`, 6 ticks) | Later |
| Menus outside M7 | Furnaces, smokers, blast furnaces, brewing stands, crafters, anvils, grindstones, stonecutters, smithing tables, looms, enchanting tables, cartography tables, beacons and lecterns open their menus; villagers and wandering traders trade | Using one of these blocks consumes the click without opening a menu (its block entity is untouched); there are no merchants | M9 (furnaces, smokers, blast furnaces, brewing stands, crafters); later (the rest; merchants with mobs, M11) |
| Loot-table containers | Opening a container with a pending `LootTable` rolls the loot into it first; breaking it in survival rolls it and drops it | Cannot be opened (nothing is sent, the key stays). Survival breaking is refused like a cancelled break: the block stays and is resent to the player (with its block entity data when the type has an update packet; `blocks_differential` pins it); creative breaking removes it without its loot | Until chest loot can be rolled (`exploration_map` needs structures) |
| Hoppers, dispensers and droppers | Move, dispense and drop items | Storage menus only | M9 |
| Blocked chests | A chest does not open under a redstone conductor or a sitting cat | The conductor test is approximated from the collision shape (a full cube, with the blocks vanilla marks otherwise); no cats | M9 (exact conductor table) |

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
| Fresh block entities of game-master and ticking blocks | A new spawner, command block, crafter, vault or sculk sensor saves its default fields | Saved with the common keys only (their fields are not modelled yet); every other new block entity gets vanilla's default fields | Later (M9 and the milestones that run them) |
| Points of interest after edits | POI records follow every block change | A `poi/` section in which Plank changed blocks is rewritten `Valid:0b`, so Paper rebuilds it from the blocks when the chunk next becomes FULL. Plank reports changed sections, not positions, so the records at the changed blocks stay in the file until that rebuild | Equivalent after Paper's rebuild |
| NBT key order on disk | Hash-map order (fastutil) | A fixed order (vanilla's insertion order); block entities in (y, z, x) order | Equivalent; tests compare compounds as maps |

## World lab

Difference categories that `worldlab` (`crates/plank-worldlab`, see `docs/testing.md`) labels
"known" instead of failing a comparison. `Scope` is `disk`, `net` or `*`; `Category` is a token
from the report (`blocks.state`, `light.sky.state`, `chunk.only_left`, ...). Rows are added only
after a real run, and only with an explanation.

Plank sends vanilla's 473-chunk view (213 at view distance 6), the same set Paper sends; the
join differentials check that set. The `net` rows `chunk.only_left` / `chunk.only_right` below
only cover chunks outside the squares `compare-net` awaits: which of those arrived before the
capture ended depends on how fast each server streams (Paper sends slower), not on what it
sends. A chunk of an awaited square is never excused (`chunk.missing`).

| Scope | Category | Reason | Status |
|---|---|---|---|
| net | `chunk.only_left` | Outside the awaited squares a chunk is in a capture only if it arrived before the capture ended: streaming speed, not the chunk set (measured at M7+M8 close: Plank 3 chunks ahead at radius 7) | Timing; permanent |
| net | `chunk.only_right` | Same as `chunk.only_left`, for chunks only Plank had sent when the capture ended | Timing; permanent |
| disk | `light.unknown` | With `[light] write-trusted` turned off (`--no-write-trusted`; on by default since the M7+M8 close), Plank writes the light it computed without Starlight states (no `isLightOn` / `starlight.light_version`), so its own Anvil worlds carry no trusted light and Paper relights such chunks on load (`run --plank-anvil --no-write-trusted`). Blocks, biomes and heightmaps are equal | Only with write-trusted off |
