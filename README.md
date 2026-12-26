# PlankMC

**PlankMC** (Plank for short) is a from-scratch reimplementation of the [PaperMC](https://papermc.io) Minecraft:
Java Edition server in Rust.

Goals:

- **Vanilla clients join unmodified.** Plank speaks the Java Edition protocol of one Minecraft
  version per start, like Paper. One build serves **26.3**, **26.4** and **26.4.1**. Without a
  choice the world decides: one saved by 26.4 or 26.4.1 starts as 26.4.1, anything else, and an
  empty folder, as 26.3. `game-version` in the `[world]` table of `plank.toml` or `--game-version`
  chooses the version and always wins. `26.4` and `26.4.1` name one mode, whose canonical release
  is 26.4.1: clients of both releases join the same server.
- **Behaves like Paper.** Plank is compared with a real Paper server by *differential tests*:
  the same scripted client drives both (in Docker) and the results are compared. The
  differences found are listed in [`docs/known-differences.md`](docs/known-differences.md).
- **Low resource usage.** No JVM, no garbage collector, compact data layouts.
- **Clean, hexagonal architecture** that can grow into Folia-style regionised multithreading
  without rewriting game logic.

> **Status: v1.0.0 "Survival".** Plank generates and hosts survival worlds (the
> overworld, the nether and the end, with their structures) that vanilla clients join and play
> in: blocks, inventories, containers and workstations, crafting, Paper's light, redstone and
> pistons, growth and fire, players with damage, effects, food and combat, projectiles, every
> mob, villagers and raids, vehicles, and the ender dragon fight. Data packs come in v1.1 and
> plugins later. See [`docs/roadmap.md`](docs/roadmap.md) for what works today and what comes
> next, and [`docs/known-differences.md`](docs/known-differences.md) for what differs from Paper.

## Non-goals

- Running Bukkit/Spigot/Paper plugins *today*. A plugin API (WASM first, then a JVM bridge for
  the public Paper API) is planned after v1.0. Data packs are planned for v1.1.
- Fabric/Forge mods, several protocol versions at once in one running server (only 26.4 and
  26.4.1 share one; otherwise use a ViaVersion proxy), Bedrock (use Geyser).

## Repository layout

| Path | Contents |
|---|---|
| `crates/` | The Cargo workspace members (see [`docs/architecture.md`](docs/architecture.md)) |
| `xtask/` | Developer automation: data extraction (the vanilla data generator and Plank's data probe), code generation, reference setup, architecture lint |
| `data/<version>/` | Data extracted from the vanilla server's built-in data generator |
| `docker/paper/` | The Paper reference server used by differential tests |
| `tests/fixtures/` | Golden packet captures and world fixtures recorded from Paper |
| `docs/` | Architecture, ADRs, roadmap, testing strategy, porting guide |
| `reference/` | *Git-ignored.* Local Paper clone and decompiled vanilla source, for reading only |

## Download and run

Each release on the repository's Releases page has one archive for each system, with checksums in
`SHA256SUMS.txt`:

- `plank-<version>-linux-x86_64.tar.gz` for 64-bit Linux on x86-64 with the GNU C library (its
  `README.txt` names the oldest version that works);
- `plank-<version>-windows-x86_64.zip` for 64-bit Windows on x86-64.

Java is not needed. There is no Docker image in this release.

1. **Make a backup** of a world or server folder before you open it with Plank. If it comes from
   Paper, read [moving a Paper server to Plank](docs/moving-from-paper.md) first.
2. Unpack the archive, open a terminal in the server folder and start the program: `./plank` on
   Linux, `.\plank.exe` on Windows. The server keeps its files in the folder you start it from, or
   in the one given with `--dir`.
3. Accept the EULA as described below. The server then downloads what it needs from Mojang (see
   [First start](#first-start)) and listens on port 25565.
4. **To stop**, type `stop` or press Ctrl-C and wait until the program ends. A forced kill skips
   the final save.

To update, stop the server, back the folder up and replace the program. Do not open the RCON port
to the internet, and behind a proxy let only the proxy reach the server port.

The first start writes `eula.txt` in the server directory (the folder with
`server.properties`: `.` unless `--dir` says otherwise) and logs that the
[Minecraft EULA](https://www.minecraft.net/eula) must be agreed to. At a console it then shows
the link and asks `EULA=`: type `true` to accept, which writes `eula=true` to the file and
starts the server; anything else stops it (a terminal nobody can type into waits at the
question; `--eula` or `EULA` avoids it). On Windows a line typed before the question appears
counts as the answer; elsewhere it is dropped. Without a console (a service, a container, a
script) there is no question and the server stops: set `eula=true` in that file, pass
`--eula true`, or set the environment variable `EULA=true` (each accepts the EULA). The
option counts, without it the variable; `false` refuses the start. Then add
`localhost:25565` to the server list of a Minecraft client of the configured version
(26.3, or 26.4.1 for a world saved by 26.4 or 26.4.1, unless you chose the version).

Two other things make a start stop and, at a console, ask whether to go on: a folder for the
worlds that is missing or has no world while the world lies elsewhere (type `create` for a new
world there), and a ban list, or the whitelist while it is on, that cannot be read (type
`continue` to run with an empty list; the file is not changed). Only an answer typed after the
question counts, for that start alone. Anything else stops the server and changes nothing. A
terminal nobody sits at waits at the question, as for the EULA; `--missing-world` answers the
first in advance. A world folder that holds files but no `level.dat` is never used for a new world.

On Windows, when a start or a run ends with an error, or the EULA is not accepted, a window opened
for this program (a double click) stays open until Enter is pressed, and closes by itself after five
minutes. A `start.bat` gets no such wait; it can end with `pause`. In the session of the Windows
services, where logins over Windows' own SSH server live too, nothing is asked: use the options.

At a terminal the console has an input line (`> `) that stays below the log, with the usual
editing keys and the commands typed earlier in this run on the up and down keys.

Logging follows the `PLANK_LOG` environment variable, a tracing filter: a level (`error`, `warn`,
`info`, `debug` or `trace`), or directives such as `plank_server=debug` (several may be separated by
commas); unset or unreadable it falls back to `info`, so a debug log is `PLANK_LOG=debug ./plank`
in a Linux shell, or `$env:PLANK_LOG = "debug"` followed by `.\plank` in PowerShell.

Start options (Paper's start-script spellings are accepted where they are named):

| Option | What it does | Default |
|---|---|---|
| `--dir <DIR>` | Server directory (holds `server.properties`, `logs/` and worlds) | `.` |
| `--world-dir <DIR>`, `--universe <DIR>`, `--world-container <DIR>`, `-W <DIR>` | World container: the folder `level-name` is relative to; a relative path is resolved against the server directory | the folder Paper's files name (see [moving a Paper server](docs/moving-from-paper.md)), else the server directory |
| `--world <NAME>`, `--level-name <NAME>`, `-w <NAME>` | World name, overriding `level-name` | `level-name` in `server.properties` |
| `--port <port>`, `--server-port <port>`, `-p <port>` | Override `server-port` | `server-port` in `server.properties` |
| `--game-version <26.3, 26.4 or 26.4.1>` | Override `[world] game-version` from `plank.toml` | `game-version` in `plank.toml`; without it the version of the world (26.4 and 26.4.1 start as 26.4.1, anything else as 26.3) |
| `--world-copy <yes or no>` | What to do when the world needs a copy before it can run: `yes` copies it and starts on the copy, `no` stops | `world-copy-on-incompatible` in `plank.toml` (`ask` by default); a start without an answer acts as `no` |
| `--missing-world <create or stop>` | What to do when the folder chosen for the worlds is not there, or has no world while another folder does: `create` makes a new world there, `stop` stops. The existing world is not touched. It does nothing together with `--world-dir`. Use it for one start: left in a start script it also answers `create` on the day the disk is not mounted | none (a console is asked; without one the start stops) |
| `--eula <true or false>` | Accept (`true`) or refuse (`false`) the Minecraft EULA for this start; `true` is written to `eula.txt` | none (the `EULA` variable, then an agreed `eula.txt`; an interactive console is asked) |
| `--nojline` | No input line at a terminal: the console reads plain lines, as it does without a terminal | off |
| `--nogui`, `-nogui`, `nogui` | Accepted for compatibility with Paper start scripts; Plank never opens a GUI | off |
| `-h`, `--help` | Print help and exit | — |
| `-V`, `--version` | Print the Plank version and exit | — |

Paper's single-dash long spellings (`-dir`, `-world-dir`, `-universe`, `-world-container`,
`-world`, `-level-name`, `-port`, `-server-port`, `-game-version`, `-world-copy`,
`-missing-world`, `-eula`, `-nojline`) are
accepted too and read as the `--` forms above.

## First start

Once the EULA is accepted, the first start downloads Minecraft's official server jar from
Mojang into `cache/mojang_<version>.jar` next to the server and verifies its SHA-1 against
the checksum pinned for the release. In 26.3 mode it downloads two, 26.3 and 26.4.1
(about 60 MB each), because Plank's engine works with the 26.4.1 data; in 26.4 mode only 26.4.1.
Plank reads from them what it may not redistribute: the English translations, structure
templates, recipes, tags, loot tables, advancements, trades, registries and world generation
data. The jars are Mojang's content and are not part of Plank; using them is subject to the
[Minecraft EULA](https://www.minecraft.net/eula). A start whose EULA is not accepted stops
before these downloads.

The server reads the jar nested inside that download, extracted to
`cache/mojang_<version>.server.jar`, and checks its SHA-1 at every start. When it is right, the
downloaded jar is not needed any more; when it is missing or wrong, it is extracted again.

To run offline (or air-gapped), copy the verified server jars to `cache/` before starting:
`mojang_26.3.jar` and `mojang_26.4.1.jar` for 26.3, only `mojang_26.4.1.jar` for 26.4; Plank
checks their SHA-1 and does not download them. Online-mode sign-in still uses Mojang's
session service, so an air-gapped server needs `online-mode=false` for players to sign in.
If neither a right extracted jar nor a verified server jar is there and it cannot be
downloaded, startup stops before the world opens with
a message naming the expected checksums and the paths. Each download
is logged with its URL.

## Building

Requirements:

- Rust, the version pinned in `rust-toolchain.toml` (rustup installs it on first use).
- A C compiler (`gcc` or `clang`) on Linux; the MSVC toolchain and the Visual Studio Build
  Tools on Windows.
- Docker only for the developer tooling that runs Java and for the tests against Paper, not to build or
  run the server: Docker Engine on Linux
  (add your user to the `docker` group), Docker Desktop with the WSL2 backend on Windows.
- [`cargo-nextest`](https://nexte.st) 0.9.115 or newer to run the tests.

These two commands are the same in a Linux shell and in PowerShell:

```sh
cargo build --release
cargo run --release -p plank-server
```

## Releasing

`cargo xtask dist` builds `plank` for the system it runs on (Linux or Windows) and writes the
release archive and `SHA256SUMS.txt` into `target/dist`. The archive holds the program, the
licences and a first-start `README.txt` (from `packaging/`). The command fails when the program
names a directory of the build machine or a linked crate has no licence text.
`cargo xtask dist-check <archive>` unpacks the archive and starts the program in it (it accepts
the Minecraft EULA for that unpacked folder). A tag `v<version>` that matches `Cargo.toml` makes
`.github/workflows/release.yml` build both archives and a draft release.

The release checklist, with the decoding of recorded frames by the real client's codecs, is in
[docs/testing.md](docs/testing.md#release-checklist).

## Online mode and proxies

`online-mode` in `server.properties` works as in vanilla (Mojang session authentication, skins,
signed chat with `enforce-secure-profile`). Proxy forwarding and the services host live in
`plank.toml` next to `server.properties`, with Paper's key names. A server moved from Paper needs
no `plank.toml` for this: the proxy keys it leaves out are read from `config/paper-global.yml`,
`spigot.yml` and `paper.yml`, and the start stops if one of them cannot be understood. See
[moving a Paper server to Plank](docs/moving-from-paper.md), which also covers the settings of
those files that are not applied. Every key of `plank.toml` stands commented out at its default in
`plank.example.toml` (in `packaging/` in this repository, and in the release archive): copy it to
`plank.toml` in the server folder and uncomment what you change.

```toml
[proxies]
# Read a HAProxy PROXY protocol v1/v2 header before every connection and use the forwarded
# client address (Paper's proxies.proxy-protocol). Off by default; when on, a connection
# without a valid header is closed.
proxy-protocol = false

[proxies.velocity]
enabled = true
online-mode = true
secret = "..."          # or the PAPER_VELOCITY_SECRET environment variable

[proxies.bungee-cord]
enabled = false
online-mode = true

[auth]
# discovery-url = "..."  # like Paper's minecraft.api.discovery.host (tests, private services)
```

Unknown keys and malformed values stop the server at startup; the Velocity secret is never logged.
With `proxy-protocol = true` every connection, status pings included, must begin with a PROXY
protocol v1 or v2 header from the proxy in front of the server; the forwarded address is used for
login (including IP bans and the session check), logs and the proxy forwarding checks. A missing
or malformed header closes the connection instead of falling back to the socket address, so direct
clients can no longer connect (Paper leaves a connection without a header open and unanswered). When proxy forwarding is on, firewall the server
port so that only the proxy can connect to it.

Connection limits live in `server.properties` as Plank-only keys (read when present, never
written): `plank-max-connections` caps how many connections may be open at once in total
(default 4096, status, login and play together) and `plank-max-connections-per-ip` caps
how many may come from one address (default 1024). A value of 0 disables that cap.
Connections over a cap are closed as soon as they are accepted.

## Worlds with data packs

Plank v1.0 loads Minecraft's built-in data only; data packs are planned for v1.1. A world that
uses data packs (anything in its `datapacks/` folder, or a non-built-in pack enabled in `level.dat`) would silently change or lose
content, so Plank refuses to open it and offers to work on a numbered copy instead:

```
Create a copy named world_v2 without data packs and start it? The original world is left untouched. [Y/N]
```

The copy has the packs removed (their files deleted, their entries moved to `Disabled` in
`level.dat`) and `level-name` in `server.properties` is pointed at it; the original world is
never modified. The numbering continues from an existing `_vN`
(`world_v2` becomes `world_v3`) and skips names that already exist.

Answer `Y` or `N` on the console, or choose without a prompt: `--world-copy=yes` copies and
starts, `--world-copy=no` stops, and `world-copy-on-incompatible = "ask" | "yes" | "no"` in
`plank.toml` sets the default (the command-line flag wins). In a non-interactive start (Docker
without `-it`, systemd) there is nobody to ask: it reads one line if one is already available
and otherwise acts as `N`, so an incompatible world never blocks forever.

## Worlds from another game version

One build serves Minecraft 26.3, 26.4 and 26.4.1. The version is configured in `plank.toml`
(`game-version = "26.3"`, `"26.4"` or `"26.4.1"` in the `[world]` table) or with
`--game-version`; the command-line flag wins. When neither is there, Plank takes the version from the
world it would open. If 26.3 and 26.4 would each open a world of their own in different folders, the
start stops and names both. A chosen version is never overruled. `26.4` and `26.4.1` are one mode: it writes
26.4.1 worlds (DataVersion 5141) and accepts players on protocol 778 (26.4) and 779 (26.4.1).
A world stores its own `DataVersion`, and Plank compares it with the configured version before
the world opens:

* **Equal**: the world opens normally.
* **26.3 or 26.4 world on a 26.4.1 server**: Plank offers to upgrade a numbered copy. The
  original is never modified, and only the copy (`world_v2`, then
  `world_v3`, ...) is upgraded to DataVersion 5141. A 26.4 world (5136) only gets the one fix
  26.4.1 added: the stored heightmaps of every chunk are dropped and recomputed on load, which
  cures rain falling in caves and monsters not spawning there. A 26.3 world gets the 26.3 to
  26.4 fixes and then that one. A world saved by a 26.4.1 pre-release (5137 to 5140) is treated
  as 26.4 data.
* **26.4.1 world that Paper or vanilla upgraded lazily**: they stamp `level.dat` at the first
  start but leave the chunk, entity and player files nobody touched as they were. Records and
  files of 26.4 (5136 to 5140) are read in place (the stored form is the same; a chunk's stored
  final heightmaps are ignored and recomputed) and saving writes 5141. If anything is still
  stored by 26.3, Plank says how much and offers the same numbered copy and upgrade, or stops.
* **26.4 or 26.4.1 world on a 26.3 server**: refused when 26.3 was chosen, with a message that
  names the way out; Plank never downgrades. A world opened by the 26.4 mode is in 26.4.1 format and cannot go back to a
  server of the original 26.4 release; vanilla and Paper 26.4.1 can open it.
* **Any other version**: refused too (newer than 26.4.1 included). The upgrade is only for
  26.3 and 26.4; open a world from an older release once in vanilla or Paper of the target
  version first.

```
Create a copy named world_v2, upgrade it from Minecraft 26.3 to 26.4.1 and start it? The original world is left untouched. [Y/N]
```

The answer comes from `--world-copy=yes|no`, then `world-copy-on-incompatible` in `plank.toml`
(`"ask"` by default), then the console; a non-interactive start without an answer acts as `N`.
The upgrade rewrites the copy's `level.dat`, chunks, entities, block entities, items and their
components, player data, maps, saved data and POI by registry name (never by raw id), then
points `level-name` in `server.properties` at the copy.

Before an upgrade or a copy, Plank takes the world's `session.lock`; a world that another
server holds stops the start. A chunk that was never finished (no light yet) holds only what
world generation had written, so Plank generates it anew and saves it; the question before the
copy says how many there are. A damaged region record is counted and named and does not stop
the upgrade: the sectors its header names are copied and left as they are. The question also
names the data packs, which the copy leaves out.

The finished copy carries a `.plank-copy` marker naming the world it came from. A later start
that still names the original stops and names the copy instead of making another one; move the
copy away to copy again. If `server.properties` cannot be written, the start goes on with the
copy and says which `--world` to use from then on.

To know whether a 26.4.1 world still holds 26.3 data, Plank reads every region record and
player file once: one full read of the world, on all processor threads, before the server
starts. It then writes `.plank-records` in the world, which is trusted while `level.dat` is
as it was then; Plank refreshes it at a clean stop. The world is read again only if
`level.dat` was saved after the marker was last written: by a Plank run that saved the level
and did not stop cleanly, or by another server. A crash before the level was saved does not
cause it. Files copied by hand into a stopped world are not noticed: delete `.plank-records`
to force the check.

While it runs, the copy holds a `.plank-upgrade` marker. If the process is interrupted, the
next start refuses that copy with a clear message instead of opening it half-upgraded; delete
the copy and let Plank copy the original again. Chunk, entity and POI records older than 26.3
are kept untouched and counted (the prompt shows the count before you accept): they stay on
disk but are not shown in 26.4.1 until the Minecraft version that wrote them upgrades them. An
I/O error, or a `level.dat`, record, player or saved-data document from a newer version, stops
the upgrade and the copy is refused.

Keep a backup of the original world: the guard never touches it, but a disk failure or a
mistake outside Plank can still lose it, and the copy is the only upgraded result.

## Commands, operators and RCON

Plank runs vanilla's commands (the list is in `docs/known-differences.md`) from players, the
console and RCON. Operators, the whitelist and bans use vanilla's files next to
`server.properties` (`ops.json`, `whitelist.json`, `banned-players.json`, `banned-ips.json`),
which Paper's files load into unchanged. RCON uses the vanilla keys: `enable-rcon`, `rcon.port`
and `rcon.password`, plus Paper's `rcon.ip` (the address RCON listens on; `server-ip` when the
key is absent, all interfaces when it is empty). A new `server.properties` has
`white-list=false` (the official server and Paper write `true`); to turn the whitelist on, add
yourself with `whitelist add <name>` from the console, then run `whitelist on`.

`/plank tps` (also `/plank:plank tps`; operators of level 2, the console and RCON) shows the TPS
over the last 1, 5 and 15 minutes and the tick times (average, least and greatest, in
milliseconds) over the last 5 seconds, 10 seconds and 1 minute, colored like Paper's `/tps` and
`/mspt`. More `/plank` subcommands will go under the same command.

## Blocks, items and light

Players break and place blocks with Paper's timing and packet order, edit signs, use their
inventory (creative mode included), storage containers (chests, barrels, ender chests, shulker
boxes, dispensers, droppers and hoppers) and the crafting table with the recipe book; dropped
items fall, are picked up and are saved with their chunk. The commands `/give`, `/clear`,
`/setblock`, `/fill` and `/recipe` are available. Light is computed by a port of Paper's
Starlight engine. Furnaces, smokers, blast furnaces, brewing stands, lecterns and the
workstations (anvil, enchanting table, grindstone, stonecutter, smithing table, loom,
cartography table, beacon) open their menus; what differs from Paper is listed in
`docs/known-differences.md`.

`spawn-protection` and `max-chained-neighbor-updates` in `server.properties` work as in
vanilla. The light engine is configured in `plank.toml`:

```toml
[light]
chunks-per-tick = 32    # chunks the server may light per tick
write-trusted = true    # save Plank's own light in Paper's Starlight form
```

With `write-trusted = true` (the default), the light Plank computed is saved the way Paper saves
its own, so Paper trusts it when it opens the world. With `false`, those chunks are saved so that
Paper relights them. Light Paper saved is kept as it is unless Plank's engine changes it.

## Ticks, fluids and redstone

The world ticks like Paper's: scheduled block and fluid ticks run in vanilla's order inside
Paper's ticking squares (`simulation-distance` and `view-distance` in `server.properties`),
with block events, block-entity tickers and Paper's per-section random ticks, and they freeze,
step and sprint with `/tick`. Saved tick lists continue where Paper or Plank left them. Water
and lava flow, convert and waterlog blocks; bubble columns, sponges and buckets work. Redstone
follows vanilla's update order (wire, torches, repeaters, comparators, observers, levers,
buttons, lamps, copper bulbs, note blocks, bells, powered doors, trapdoors and fence gates,
dispensers, droppers and the crafter), and pistons move blocks with Paper's changes. The game
rules `random_tick_speed`, `water_source_conversion` and `lava_source_conversion` apply.
Operators can subscribe to the `minecraft:neighbor_updates` debug channel to watch the update
order. Pistons push entities, pressure plates and tripwire react to them and TNT is primed.

Blocks grow, decay and burn as on Paper: crops, stems, berries, cocoa, sugar cane, cactus,
bamboo, kelp, vines, chorus, mushrooms and eyeblossoms grow, farmland dries and gets wet, grass,
mycelium and nylium spread, leaves decay, ice and snow melt by block light, rain and snow freeze
water, pile snow and fill cauldrons by biome temperature, and fire spreads, burns out and is
lit by lava, flint and steel and fire charges (nether portals light in their frames). Coral
dies out of water, budding amethyst grows, copper weathers and pointed dripstone grows and drips;
bone meal grows plants, trees and huge mushrooms. Furnaces, smokers and blast furnaces cook,
campfires cook food, brewing stands brew, hoppers move items between containers (the composter
included), and the daylight detector, rails, jukeboxes, lecterns and shelves work. Saplings grow
into trees, and eggs hatch their mobs. The game rules
`fire_spread_radius_around_player`, `max_snow_accumulation_height` and `spread_vines` apply;
Paper's growth, fire, frosted-ice and hopper settings are fixed to their defaults.

Paper's per-tick caps on scheduled ticks are set in `plank.toml`:

```toml
[ticks]
max-block-ticks = 65536   # scheduled block ticks run per game tick at most (at least 1)
max-fluid-ticks = 65536   # scheduled fluid ticks run per game tick at most (at least 1)
```

Ticks over a cap run first in the next game tick.

The permission level stored command-block and minecart commands run with (Paper's
per-world setting, one global value here):

```toml
[command-blocks]
permissions-level = 2   # gamemaster; 0..4 like the operator levels
```

As on Paper, `allow-nether` in `server.properties` and `allow-end` in `plank.toml` decide whether
the nether and the end are loaded at all (both on by default; `allow-end` in
`bukkit.yml` is not applied):

```toml
[levels]
allow-end = true   # Bukkit's settings.allow-end: off, the end is neither loaded nor saved
```

Paper's portal radii are set in `plank.toml` under the same names:

```toml
[portals]
portal-search-radius = 128                      # destination search radius (before scaling)
portal-create-radius = 16                       # spiral radius when a portal is built
portal-search-vanilla-dimension-scaling = true  # into the nether: radius / 8
#nether-ceiling-void-damage-height = 128         # or "disabled" (the default): void hurt, no linking or building at/above it in the nether
enable-zombie-pigmen-portal-spawns = true       # Spigot's switch: portals spawn piglins at all
nerf-pigmen-from-nether-portals = false         # Paper's switch: portal piglins spawn unaware
#disable-end-credits = true                     # Paper's switch: skip the first-exit credits screen
```

A disabled level is not listed at login, its portals do nothing, a player saved in it joins the
overworld at their saved position, and commands naming it fail as for an unknown dimension. Paper's other redstone and fluid settings are
fixed to their defaults (vanilla redstone, no piston duplication, `water-over-lava-flow-speed`
5); a world that enables the `redstone_experiments` feature logs a warning and runs vanilla
redstone.

## Entities, living players and combat

Dropped items, experience orbs, falling blocks and primed TNT behave as on Paper, with Paper's
entity activation range: items glide, float, merge and are pulled by hoppers, orbs follow
players and repair with Mending, sand, gravel, concrete powder, anvils and stalactites fall,
and TNT is primed by power, fire, flint and steel, fire charges and dispensers and explodes with
vanilla's rays and Paper's block order. Item frames, paintings and armor stands are placed,
filled, posed and broken, minecarts and boats are ridden, and leashes hold mobs. Players have
health, armor and attributes, take fall, fire, lava, contact,
drowning, suffocation and void damage, get every status effect, eat and drink, gain
experience, die with Paper's drops and messages and respawn at beds, respawn anchors or
`/spawnpoint`; they fight with Paper's attack strength, crits, sweeps, knockback and enchantment
effects, and the server replays their moves with real collisions. The commands `/summon`,
`/kill`, `/damage`, `/effect`, `/spawnpoint`, `/experience` and `/attribute` are available, and
selectors reach entities. The game rules for drops, TNT, damage kinds, regeneration,
`keep_inventory`, death messages, `immediate_respawn` and `pvp` apply; Paper's entity, hunger,
TNT and explosion settings are fixed to their defaults. Projectiles (arrows, tridents,
throwables, potions, fireballs, wind charges, fireworks), bows, crossbows, dispensers shooting,
shields, the mace, spears and elytra gliding follow Paper, and so do mobs, natural spawning,
villagers and raids.

## Development

```sh
cargo fmt --all                                   # format
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run --workspace                     # unit, property and golden tests
cargo xtask check-arch                            # enforce the hexagonal dependency rules
cargo xtask codegen --check                       # generated code is up to date
cargo deny check                                  # licenses and advisories
```

The differential suites compare Plank with Paper servers in Docker
([`docs/testing.md`](docs/testing.md)):

```sh
docker compose -f docker/paper/compose.yml up -d --wait
cargo nextest run --workspace --features plank-testkit/docker --profile docker --run-ignored all
```

Developer tooling (`extract-data` and `decompile` run Java in Docker):

```sh
cargo xtask extract-data      # run the vanilla data generator and the data probe, refresh data/<version>/
cargo xtask codegen           # regenerate Rust tables from data/<version>/
cargo xtask paper-ref         # clone Paper into reference/paper (read-only reference)
cargo xtask decompile         # decompile the vanilla server into reference/vanilla-src
```

See [`CONTRIBUTING.md`](CONTRIBUTING.md) for the clean-room rules and the commit conventions.

## License

Copyright (C) 2026 PlankMC contributors

PlankMC is free software: you can redistribute it and/or modify it under the terms of the
[GNU General Public License v3.0](LICENSE) as published by the Free Software Foundation. It is
distributed WITHOUT ANY WARRANTY; see the license for details. Ported third-party code keeps its
own notices; see [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).

PlankMC is not an official Minecraft product and is not approved by or associated with Mojang
or Microsoft. It contains no Minecraft game code or assets. `data/<version>/` holds facts such as ids,
numbers and block shapes, extracted with Mojang's own data generator and a probe. It does include a Rust port of
Brigadier, Mojang's command library, which Mojang publishes under the MIT license. The official
Minecraft server jars are downloaded from Mojang at first start (see "First start") and are
not redistributed. You need your own copy of Minecraft to play.
