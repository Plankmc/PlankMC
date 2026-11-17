# Known differences from Paper

Differences found by the differential tests (Paper `26.3-251-main@da964e3`) or by inspection.
Each one is either intentional or scheduled; nothing here is unknown.

| Area | Paper | Plank | Status |
|---|---|---|---|
| Status `version.name` | `Paper 26.3` | `26.3` | Intentional (server branding) |
| Brand (`minecraft:brand`) | `Paper` | `Plank` | Intentional |
| `chat_type` registry | Adds `paper:raw` (with data, sorted by path between `msg_command_outgoing` and `say_command`) | Vanilla entries only | Intentional until the chat API exists; chat type ids after index 3 therefore differ |
| Heightmap order in chunk packets | Hash-map order (observed `1, 5, 4`) | `1, 4, 5` | Equivalent; tests compare order-insensitively |
| Chunk sending | Moonrise loader: no `chunk_batch_start/finished`, rate-limited by config; 473 chunks at view distance 10 | The same 473 chunks (vanilla `ChunkTrackingView`, two-chunk buffer), sent with vanilla's `PlayerChunkSender` batches paced by client feedback, without Moonrise's rate limiter. A chunk is sent once it and its 8 neighbours are loaded | Intentional (vanilla pacing); a limiter can be added later |
| Chunk loading | Moonrise loader and generation pipeline | Loads a square of view distance + 2 around each player (625 chunks at 10) nearest first, at most 105 loads in flight per player and 512 overall; the client's view distance has no effect | Equivalent area; scheduling differs |
| Join sequence | Also sends recipes, entity event (op level), recipe book, server data, inventory contents, chunk cache radius, simulation distance, a second level-info burst, post effects, commands, entity data, advancements, health, experience, attributes | Login, difficulty, abilities, held slot, position, level info, game event 13, ticking state/step, chunk center, tab list | Filled in as features land (M4–M7) |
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
| Game rules | Every rule is simulated | Every rule is stored, typed, settable with `/gamerule` and saved; `send_command_feedback`, `log_admin_commands`, `reduced_debug_info`, `advance_time` and `advance_weather` take effect. `player_movement_check`, `elytra_movement_check`, `locator_bar` and `spawn_*` are still hard-coded to their defaults, and rules for systems Plank lacks have no effect | Later milestones |
| Spigot/Paper settings | `spigot.yml`, `paper-*.yml` (tracking range, movement thresholds, chat spam) | Defaults compiled into `ServerSettings`; only `allow-flight` is read (`server.properties`) | Until a Plank config file needs them |
| Chat | Signed chat with chat sessions; spam throttling; commands; chat reports | Signed chat: sessions validated against the services keys, signature chains, last-seen acknowledgements and the per-receiver signature cache; an already-expired key is accepted like vanilla (messages then get `chat.disabled.expiredProfileKey`). Commands have Paper's spam throttle; chat messages do not yet. Chat reports are client-side only | Later (chat spam) |
| Join message after a rename | `multiplayer.player.joined.renamed` with the previous name | The same, from Plank's `usercache.json` | Equivalent |
| Kick log line | Logs the kick reason | Kicks are logged as `lost connection: Disconnected` | Later |
| Shutdown | Players get quit messages and tab list removals while the server stops | Players are disconnected without quit broadcasts | Later |
| `plank-pregen-radius` | No such key (Paper pregenerates nothing; plugins such as Chunky do) | Plank-only `server.properties` key, read but never written: the pregeneration radius for a newly created world (default 32, 0 disables). A value that is not a number from 0 to 1 875 000 (`MAX_PREGEN_RADIUS`, the world's edge in chunks) is a configuration error and the server refuses to start | Intentional (D18) |

## Commands

| Area | Paper | Plank | Status |
|---|---|---|---|
| Available commands | Every vanilla command plus Bukkit/Paper commands (`version`, `plugins`, `paper`, `tps`, ...) | 32 vanilla commands: `help`, `list`, `kick`, `ban`, `ban-ip`, `pardon`, `pardon-ip`, `banlist`, `op`, `deop`, `whitelist`, `stop`, `save-all`, `save-on`, `save-off`, `transfer`, `say`, `me`, `msg`/`tell`/`w`, `teleport`/`tp`, `gamemode`, `defaultgamemode`, `title`, `tellraw`, `difficulty`, `time`, `weather`, `gamerule`, `seed`, `setworldspawn`, `tick`, `version` (vanilla's). Others are unknown commands | Later milestones (`kill`, `spawnpoint`, `execute`, inventories, entities, scoreboard) |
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
| IP bans | IPv6 addresses compared by their first group (vanilla bug) | Full address | Intentional |
| Ban dates | JVM default time zone | Local time zone on Linux; UTC on Windows (no tz database) | Intentional |
| Legacy list files (`ops.txt`, `banned-players.txt`) | Converted once | Ignored with a warning | Intentional |
| `white-list` default | `true` in a new `server.properties` | `true` in a new file; `false` (with a notice) when an existing file lacks the key | Intentional (no lock-out on upgrade) |
| `rcon.ip` | Read | Not read; RCON binds to `server-ip` | Later |
| Console completion | JLine tab completion | None | Later |

## World data

How Plank reads and writes Anvil worlds compared with Paper. The safety rules behind most rows
are in [ADR 0009](adr/0009-persistence-safety.md).

| Area | Paper | Plank | Status |
|---|---|---|---|
| Light of untrusted chunks | Starlight relights chunks saved without trusted Starlight data | Trusted Starlight light is used verbatim; chunks saved by vanilla, malformed light data and generated chunks get Plank's simple light | M8 (light engine) |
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
| Weather, game rules, world border | Simulated and saved | Read where needed (`advance_time`) and left untouched on disk | Later milestones |
| Stopping | A JVM shutdown hook saves on SIGINT, SIGTERM and SIGHUP and on console close | `stop`, Ctrl-C, SIGTERM and SIGHUP (Unix) and console close, Ctrl-Break and system shutdown (Windows) run the full save (players, chunks, `level.dat`, IO drain). The save can take longer than the default grace periods: use `docker stop -t 60` (or `stop_grace_period`) and a systemd `TimeoutStopSec` of a minute or more. Windows kills a process about 5 s after its console window is closed, so stop with `stop` or Ctrl-C there. SIGKILL loses everything since the last autosave | Equivalent |
| Pregeneration | None built in | A new world is pregenerated before the network binds; an interrupted run is **not** resumed on a later start | Intentional (D18) |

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

| Area | Paper | Plank | Status |
|---|---|---|---|
| More than 750 block entities in a chunk | Each further block entity with an update packet is sent as a separate `block_entity_data` packet after the chunk | All block entities are sent inside the chunk packet (the 750 overflow rule is not ported) | M7 |
| Block entity validation | Drops block entities whose block does not have one, and unknown ids | No validation; unknown block entity ids are kept (not sent) | M7 |
| Entities | Loaded, simulated and sent | Players are tracked and sent (M4); `entities/` and `poi/` are never written and stored mobs and items are not sent to clients | M10/M11 ([ADR 0010](adr/0010-entities-and-poi.md)) |
| NBT key order on disk | Hash-map order (fastutil) | A fixed order (vanilla's insertion order); block entities in (y, z, x) order | Equivalent; tests compare compounds as maps |

## World lab

Difference categories that `worldlab` (`crates/plank-worldlab`, see `docs/testing.md`) labels
"known" instead of failing a comparison. `Scope` is `disk`, `net` or `*`; `Category` is a token
from the report (`blocks.state`, `light.sky.state`, `chunk.only_left`, ...). Rows are added only
after a real run, and only with an explanation.

The former `chunk.only_left` / `chunk.only_right` rows are gone: Plank now sends vanilla's
473-chunk view (213 at view distance 6), the same set Paper sends.

| Scope | Category | Reason | Status |
|---|---|---|---|
| disk | `light.unknown` | Plank never marks light it computed as trusted (no `isLightOn` / `starlight.light_version`, R36), so its own Anvil worlds carry no Starlight states; Paper relights such chunks on load (`run --plank-anvil`). Blocks, biomes and heightmaps are equal | By design |
