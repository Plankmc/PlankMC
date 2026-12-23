# plank-worldlab

`worldlab` generates the same world with Plank and with Paper 26.3 and compares them chunk by
chunk, so "Plank generates what Paper generates" is checked over whole areas instead of one
chunk:

| Comparison | Paper side | Plank side |
|---|---|---|
| **Disk** | a throwaway Paper container pregenerates a square of chunks; its Anvil world is read by an independent region reader written for this crate | Plank's generator run in-process (`plank-worldgen`, light and heightmaps as the server sends them), stored as a normalized dump |
| **Network** | the testkit client joins the Paper container | the testkit client joins Plank started in-process with the same settings |

Every source is reduced to one model (`model::NormalizedChunk`: block state names with all
properties, biome names, the three client heightmaps, light as the client sees it, block
entities; for Anvil worlds also the saved scheduled tick lists) and compared by `diff`. Reports are written as Markdown, JSON and a self-contained
HTML page with a chunk map per comparison.

Tooling layer: it may depend on anything and is never a dependency of the server.

## Prerequisites

* **Docker Desktop** running, with the `docker` CLI on `PATH`. The image
  `itzg/minecraft-server:java25` is pulled on first use (about 1 GB).
* The Paper runtime cache of the test kit, `target/plank-paper-cache/<build>/` (the server
  jar with its libraries and the patched server, about 220 MB). It is copied out of the
  reference container (`docker compose -f docker/paper/compose.yml up -d --wait`) the first time
  a world lab container or a differential test needs it; an existing cache is reused when the
  reference container is not running.
* `curl` on `PATH` and network access once, to download the pinned Chunky plugin
  (`Chunky-Paper-1.5.66.jar`, checked against its SHA-256) into `target/plank-worldlab-cache/`.

A container then starts from a fresh volume with the cached runtime copied in (`TYPE=CUSTOM`):
nothing is downloaded or patched and it is ready about 15 s after it was created. Without a
runtime cache, with a `--paper-build` other than the cached build, or when Chunky cannot be
downloaded, the container downloads Paper 26.3 (and Chunky from Modrinth) itself as before,
which takes about 50 s on a warm connection.

Build once (release is recommended for large squares):

```sh
cargo build --release -p plank-worldlab
# then target/release/worldlab ..., or: cargo run --release -p plank-worldlab -- <command> ...
```

## Commands

Shared options:

| Group | Options (defaults) |
|---|---|
| world | `--type flat\|normal` (flat), `--seed` (1234567890), `--radius` chunks (8), `--center x,z` chunk (0,0), `--generator-settings JSON`, `--structures` |
| paper | `--image` (`itzg/minecraft-server:java25`), `--paper-build` (the runtime cache's build; another build is downloaded), `--memory` (2G), `--view-distance` (6, also used for Plank), `--keep-container`, `--startup-timeout` seconds (600) |
| diff | `--max-examples` (20), `--known-differences PATH` (`docs/known-differences.md`), `--no-light`, `--no-block-entities` |

The square is `center ± radius` chunks on both axes: radius 8 is 17 × 17 = 289 chunks.

### `run`: everything at once

```sh
worldlab run --type flat --seed 1234567890 --radius 8            # disk + network
worldlab run --skip-disk --positions "320,0;-200,96"             # network only, extra columns
worldlab run --skip-net --radius 32                              # disk only
worldlab run --type normal --skip-net --paper-twice              # plus Paper's own spread
```

`paper-gen` + `plank-gen` + `compare-disk` + `compare-net`, into one directory (default
`target/worldlab/<YYYYMMDD-HHMMSS>/`, or `--out DIR`). A failing stage is recorded in the report
and the independent stages still run. The Paper "play" container of the network comparison is
started first, so that its startup overlaps the disk stages, and is removed at the end.

`--paper-twice` pregenerates Paper a second time (`<out>/paper2`) and, for a noise world, prints
one line per judged group and flower block: both Paper totals, Plank's total, its signed
distance to the Paper mean and the distance between the two Paper worlds. The verdict stays the
first Paper world's.

### `paper-gen`: Paper's world

```sh
worldlab paper-gen --type flat --radius 8 --out target/paper-r8
worldlab paper-gen --radius 32 --pregen forceload --out target/paper-r32
```

Starts a container `plank-worldlab-<n>` (label `plank.worldlab`, free host ports from 25600,
fresh anonymous volume with the cached runtime and Chunky, offline, no mobs, structures off
unless `--structures`), waits for Paper's `Done` line, pregenerates the square, runs
`save-all flush`, stops the server, copies `/data/world` to `<out>/world`, writes
`<out>/worldlab-paper.json` (spec, Paper version and build, where Paper came from
(`paper_source`: `cache` or `download`), pregeneration strategy, chunk counts, timings) and
removes the container and its volume.

`--pregen`:

* `auto` (default): the Chunky plugin generates the square (about 1600 flat chunks per second);
  chunks still not `minecraft:full` on disk are topped up with forceload. If the container
  cannot start with Chunky, it is restarted without it.
* `chunky`: Chunky only.
* `forceload`: RCON `forceload add` over rectangles of at most 256 chunks, each polled until
  its chunks are `minecraft:full` on disk.

### `plank-gen`: Plank's side

```sh
worldlab plank-gen --type flat --radius 8 --out target/plank-r8
```

Generates the square in-process with Plank's generator and writes a normalized dump
(`worldlab-normalized.json` + `chunks.jsonl.gz`). Light comes from Plank's engine: the square
plus one ring is generated unlit and lit from the centre like the server's lighting step, so
custom flat presets with water or emitting layers compare too. `--type normal` is unsupported
until milestone M12 (noise world generation).

`--anvil` starts the real server instead and keeps its Anvil world in `<out>/world`, with
`plank.toml`'s default `[light] write-trusted`, so its light is written in Starlight form.
`run --plank-anvil` does the same inside `run`: no `light.unknown` row excuses Plank's light
then. `--no-write-trusted` (on both) turns the setting off; the D36 pin
(`known::WRITE_TRUSTED_DEFAULT`) then excuses the untrusted light.

### `compare-disk`

```sh
worldlab compare-disk --paper target/paper-r8/world --plank target/plank-r8
worldlab compare-disk --paper target/paper-r8/world --plank-inprocess --radius 8
```

Reads Paper's Anvil world (zlib, gzip, uncompressed and LZ4 chunks, external `.mcc` files) and
compares every chunk that is `minecraft:full` on both sides, inside the square of the dump (or
of the world options with `--plank-inprocess`). `--plank DIR` also accepts an Anvil world
written by Plank. `--report DIR` sets the report directory.

When both sides are Anvil worlds (Paper's and Plank's `--plank DIR` world, and in `run
--plank-anvil`, `edits` and `ticks`) the chunks' saved `block_ticks` and `fluid_ticks` are
compared too (`ticks.block`, `ticks.fluid`, see "Output"); against the generator or a dump,
which store none, a note says they were not compared.

For `--type normal` worlds the exact comparison keeps only the chunks and the biomes; blocks,
heightmaps, counts, light and block entities are compared statistically (`stats.rs`, section
"Statistics" of the report, its own verdict and exit status). `--statistical` forces this for an
Anvil world whose type is unknown.

### `compare-stats`

```sh
worldlab compare-stats --a target/paper-a/world --b target/paper-b/world --radius 4
```

The calibration: the statistical comparison of two Paper worlds of the same seed. Its summary
line says how close each statistic came to its limit (the `Tolerance::default` limits are chosen
so that it passes with a margin).

### `compare-net`

```sh
worldlab compare-net --radius 4 --positions "320,0;-200,96"
```

Starts a Paper container and Plank in-process with the same settings, joins both with the
testkit client, visits spawn and each extra block column (Paper: RCON `tp`; Plank: a movement
packet) and compares every `level_chunk_with_light` received from both.

At each position the client waits for the square of radius `view distance - 1` around it
(inside both servers' send range). A chunk of those squares that a server did not send, or had
not sent when the 60 s wait timed out, is `chunk.missing`; a chunk packet that cannot be decoded,
or that uses a palette bit width or heightmap length the vanilla client would read differently,
is `chunk.skipped`. Both always fail: the known `chunk.only_left`/`chunk.only_right` rows only
cover chunks outside the awaited squares, where Paper's and Plank's loaders legitimately differ.

### `relight-disk`: Plank's light engine against Paper's saved light (M8)

```sh
worldlab paper-gen --type normal --radius 12 --out target/paper-noise-r12
worldlab relight-disk --paper target/paper-noise-r12/world                # interior 10
worldlab relight-disk --paper target/paper-noise-r12/world --order fixlight
```

Reads Paper's world, strips each FULL chunk of the square of its light and light-trust flags
(`isLightOn`, `starlight.light_version`, the sections' `BlockLight`, `SkyLight` and
`starlight.*_state`), reads it with Plank's codec, relights the square in-process with Plank's
engine (`--order load`: rings from the centre, each chunk lit like the server's lighting step;
`--order fixlight`: one `/paper fixlight` batch), encodes each chunk as `[light]
write-trusted` writes it and compares its light with Paper's on the interior (`--interior`,
default R - 2: the outer rings lack a lit neighbourhood). Saved Starlight states a client cannot
see (`Hidden` vs `Null`) are counted in `light.*.state` with a note. The square comes from
`worldlab-paper.json` next to the world unless `--radius`/`--center` are given.

### `edits`: the light edits script (M8)

```sh
worldlab edits --view-distance 6                     # Plank's default: write-trusted on
worldlab edits --view-distance 4 --no-write-trusted  # Plank with write-trusted off
```

Sends the same `/setblock` and `/fill` list (light sources next to chunk borders, a roof placed
and removed, slab and stair next to light, a pit under the sky, water, a wall on a border) over
RCON to a throwaway Paper and to Plank in-process, both classic flat with the same view
distance V, one edit at a time, in chunk E = (V + 1, 0). Three clients per server: one in chunk
(0, 0), for which E is a border chunk; one standing in E (E is interior for it); one that joins
after the edits. The report has three comparisons: `disk` (both worlds after `save-all flush`,
the square of `--compare-radius` around E), `net` (the rejoin's chunk packets of that square)
and `border` (the border client's chunk packets with every later `light_update`,
`block_update` and `section_blocks_update` folded in, by content). The `light_update` stream
is checked too: E is a border chunk on both, both send light for the same chunks, the interior
client gets none, and per edit light and block updates come in the same order or as
`known::LIGHT_TIMING` pins it (Plank one tick after the block update, D35). Failed checks are
errors of the run. Both worlds' region files are kept under `<out>/paper` and `<out>/plank`.

### `ticks`: scheduled ticks on disk (M9, M9b)

```sh
worldlab ticks --scenario crates/plank-worldlab/scenarios/torch-tower.txt
worldlab ticks --scenario crates/plank-worldlab/scenarios/dam-break.txt --view-distance 4 --steps 60
```

Runs one scenario file on a throwaway Paper (a world lab container, structures off, driven
over RCON) and on Plank in-process (RCON too), both at view and simulation distance
`--view-distance` (6; at least 3):

1. the world rules of the M9 suites (`spawn_mobs`, `spawn_monsters`, `mob_griefing` false,
   `random_tick_speed` 0, `fire_spread_radius_around_player` 0, `advance_weather` false,
   clear weather, the day clock stopped), then `tick freeze`, before anyone joins and before
   anything is built; then, still frozen, the scenario's own settings (M9b): its `rule` lines,
   its `weather` and its `time` (applied after the freeze, so a high `random_tick_speed` does
   not run before the build);
2. one client (`Ticker`) joins, is put in creative mode (`gamemode creative Ticker`, so that
   neither server kicks it for floating above noise terrain), is teleported to the scenario's
   `player` position and waits for every chunk within `view distance - 1` of its chunk; the
   game time must not have moved;
3. on a `normal` world, Paper's terrain is saved and its world copied without the players'
   files: Plank, which cannot generate noise terrain yet (M12), runs on that copy, and the
   client joins it as a new player, as it joined Paper;
4. the builds, as `setblock … strict` / `fill … strict` (no updates, no `onPlace`, nothing
   scheduled); each must succeed on both servers;
5. the one trigger command, sent as written;
6. `tick step N` (`--steps` overrides the scenario's), waiting until the game time advanced by
   exactly N (within `N × step_ms` + 30 s), then a second of frozen ticks;
7. `save-all flush`; both worlds' region files are kept under `<out>/paper` and `<out>/plank`.

The report's `disk` comparison covers the scenario's `area` (every chunk of it required) like
`compare-disk`: blocks, heightmaps, light, block entities and the saved tick lists; with
`levels` only the sections overlapping those heights (outside them Paper's side stands for
both, and block entities and saved ticks there are dropped on both sides). The scenarios of the
milestone closes are in `scenarios/`. M9: water and lava sources on flat (`water-lava-flat`)
and on Paper's noise terrain with baked positions (`water-lava-noise`), a dam break, a 2×2
piston door, an observer clock, a torch tower and a slime contraption. M9b, compared exactly:
`rail-network` (rails, and two dry corals whose death ticks are compared by window),
`hopper-chain` and `furnace-array`; compared after saturation (random ticks are unseeded on both
servers, so these run long enough for the end state to be deterministic): `crop-farm`,
`grass-spread`, `leaf-decay` and `frozen-border` (Paper's noise terrain under rain).

Scenario format: one entry per line, a key and its values separated by spaces; lines starting
with `#` are comments.

| Key | Values | |
|---|---|---|
| `name` | free text | optional (default: the file name without extension) |
| `world` | `flat` or `normal` | optional, default `flat` (classic superflat); `normal` is Paper's noise terrain, copied for Plank (step 3) |
| `seed` | integer | optional, default 1234567890 |
| `player` | `x y z` | required: where the client stands (feet) |
| `area` | `x z radius` | required: the compared chunks, the square of `radius` chunks around the chunk of block column `(x, z)` |
| `set` | `x y z block` | a build, sent as `setblock x y z block strict` |
| `fill` | `x1 y1 z1 x2 y2 z2 block` | a build, sent as `fill … block strict` (at most 32768 blocks) |
| `trigger` | a command | exactly one, after the builds; sent as written |
| `steps` | 1..=24000 | required: game ticks after the trigger |
| `rule` | `name value` | M9b, any number: `gamerule name value` after the freeze, overriding the defaults of step 1 (`random_tick_speed 4096`, `block_drops false`, ...) |
| `weather` | `clear`, `rain` or `thunder` | M9b, optional, default `clear`: `weather <kind> 1000000` after the freeze (the weather does not advance; rain ramps up over the first steps on both servers alike) |
| `time` | 0..24000 | M9b, optional, default 6000 (noon): `time set` after the freeze (the day clock stays stopped) |
| `step_ms` | 1..=10000 | M9b, optional, default 150: the wall-clock budget per step, for saturation runs at a high `random_tick_speed` |
| `levels` | `min_y max_y` | M9b, optional: compare only the sections that overlap these block heights |

Coordinates are absolute integers; `block` is a block state as commands take it
(`minecraft:repeater[delay=2,facing=west]`), optionally followed by block entity data
written without spaces (M9b:
`minecraft:hopper[facing=down]{Items:[{Slot:0b,id:"minecraft:stone",count:5}]}`), checked
against Plank's block data when the file is read. Every build and the whole area must lie within `view distance - 1` chunks of the
player's chunk. Example:

```text
name    torch tower
player  8 -60 24
area    0 -8 1
fill    0 -60 -8 0 -46 -8 minecraft:stone
set     0 -59 -8 minecraft:redstone_torch[lit=true]
trigger setblock 0 -60 -8 minecraft:redstone_block
steps   9
```

### `entities`: entity scenarios (M10)

```sh
worldlab entities --scenario crates/plank-worldlab/scenarios/entities/drop.txt
worldlab entities --scenario crates/plank-worldlab/scenarios/entities/tnt-field.txt
worldlab entities --scenario crates/plank-worldlab/scenarios/entities/survival-soak.txt --seconds 30
```

Runs one entity scenario on a throwaway Paper and on Plank in-process, both started like the
tick suites' servers (the test kit's `TickServer`: classic flat, structures off, no mob
spawning, `random_tick_speed` 0, Paper's default configuration) and driven over RCON, at view
and simulation distance `--view-distance` (6). `--steps` and `--seconds` override the
scenario's. Four kinds, each compared its own way:

* **`drop`** (frozen): strict builds lay out terrain and columns of gravity blocks on glass
  supports; the triggers remove every support while the game is frozen (one pulse); `tick step
  N`; both saved worlds are compared on disk like `ticks` (blocks, heightmaps, light, block
  entities, saved tick lists), with one window: anvils whose damage stage alone differs are
  `blocks.anvil_damage` (the chip on landing is random, M10 D3), and the two servers' chip
  rates must agree within 3σ + 0.1. The saved entity chunks are compared by census.
* **`craters`** (frozen): platforms with embedded TNT at the scenario's `site`s, one redstone
  pulse, `tick step N` past the fuses. Per site, the blocks the builds placed within `rings`
  blocks that are air afterwards are counted per ring of distance; per ring the means over the
  sites must agree within three pooled standard deviations plus one block (design §4).
  Inside the crater spheres Paper's side stands for both (and for the light, heightmaps and
  section counts of the chunks they touch); everything else is compared on disk exactly.
  Item totals are compared statistically.
* **`living`** (real time; players are never frozen): one scripted survival client per
  `stand` joins, is teleported onto it, the builds are placed under the players, the triggers
  (effects) are sent and the crew is pumped for `seconds`. Health and food are sampled every
  second from each player's last `set_health`; the per-second means over the players, the end
  values and the deaths are compared within the scenario's tolerances.

* **`gallery`** (frozen, M10b): two repeater-ring clocks fire dispensers of arrows, snowballs and
  fire charges at targets wired to lamps and at a floor button; `tick step N` over thousands of
  steps. The `lamp` key names a lamp block: its pulses (count, ticks lit, median length) are
  read from block updates by arrival time and compared statistically. The `zone` key counts the
  projectiles per zone and type: totals must agree within the random-count bound, deterministic
  values exactly. A target's window level and fire counts are notes. Items that match nothing
  one-to-one count as `entities.scatter` when their group's totals match on both sides (a
  random scatter beyond the tolerance would otherwise be `entities.position`).

Frozen runs, on each server: the world rules (`mob_griefing` off, no fire spread, the day clock
stopped) and the scenario's `rule`, `weather`, `time` and `difficulty`; the observer
(`Watcher`) joins, is made creative, is teleported to `player` and waits for its chunks; every
non-player entity is killed twice (Paper's flat world starts with animals); `tick freeze`; the
builds (each must succeed); the triggers; `tick step N`; `save-all flush`; the server is
stopped and its `region` and `entities` folders are kept under `<out>/paper/world` and
`<out>/plank/world`.

Saved entities are compared by census group (an item by its item id, a falling block by its
block state, anything else by its type). Anvil items of every damage stage form one group, `item minecraft:anvil (any stage)`. Never compared: `UUID`, `Motion`, `Rotation`, `Pos`
(matched by tolerance instead), `WorldUUIDLeast`/`Most` and keys starting with `Paper.`,
`Bukkit.` or `Spigot.`; key sets are compared as sets (Paper writes them in hash order).
Each unit (an item stack once per item, so merges do not matter) is matched to the nearest
unmatched unit of its group on the other side within the scenario's `tolerance`; the items of
a `craters` scenario are compared by totals only.

The report has the `disk` comparison (frozen kinds) and an `entities` comparison (frozen
kinds) or a `living` one, with these categories beside the chunk differ's:

| Category | Counts |
|---|---|
| `blocks.anvil_damage` | an anvil whose damage stage alone differs (same facing). Known by the built-in pin `known::ANVIL_DAMAGE` |
| `entities.count` | a census group whose total (items: the sum of the stack counts) differs |
| `entities.count.random` | a `craters` item group whose totals differ by at most `3 √(a + b) + 2` (explosion drops follow a random crater). Known by `known::RANDOM_COUNT` |
| `entities.position` | a unit without a counterpart within the tolerance |
| `entities.scatter` | a unit matched within the tolerance but more than 0.001 blocks away (random spawn motion). Known by `known::SCATTER` |
| `entities.data` | a group whose key sets differ, a matched entity whose deterministic values differ (falling block state, `Time` and fall hurt keys; primed TNT `fuse`, `block_state`, `explosion_power`), or an entity saved outside the chunk it stands in |
| `entities.anvil_item` | the anvil items (one census group whatever their stage) whose per-stage totals differ. No pin: a broken falling anvil drops the stage it started its last tick with on both servers (a Plank bug the `drop` scenario found, fixed in the M10 W5 fix batch), so any difference fails |
| `craters.ring` | a ring whose means differ beyond the bound |
| `craters.ring.random` | a ring whose means differ within the bound. Known by `known::CRATER` |
| `living.health` / `living.food` | the largest per-second gap of the players' mean health (food) beyond the tolerance, end values beyond three pooled standard deviations plus the tolerance, or a different number of deaths |
| `living.timing` | health or food that differ within the tolerances (real-time sampling). Known by `known::LIVING_TIMING` |

In the `entities` and `living` comparisons "chunks compared" counts the area's chunks and the
players compared, so a comparison that compared nothing still fails.

Entity scenario files live in `scenarios/entities/` (M10: `drop`, `tnt-field`,
`survival-soak`; M10b: `gallery`) and use the `ticks` format with these keys:

| Key | Values | |
|---|---|---|
| `name` | free text | optional (default: the file name without extension) |
| `kind` | `drop`, `craters`, `living` or `gallery` | required |
| `seed` | integer | optional, default 1234567890 |
| `player` | `x y z` | frozen kinds: where the observer stands (feet) |
| `area` | `x z radius` | frozen kinds: the compared chunks |
| `set` / `fill` | as in `ticks` | strict builds |
| `trigger` | a command | at least one, after the builds, in file order (frozen kinds: all before the first step; `living`: when the clock starts) |
| `steps` | 1..=24000 | frozen kinds, required |
| `rule` | `name value` | any number: `gamerule name value` before the build |
| `weather` | `clear`, `rain` or `thunder` | optional, default `clear` |
| `time` | 0..24000 | optional, default 6000 |
| `difficulty` | `peaceful`, `easy`, `normal` or `hard` | optional, default `normal` |
| `tolerance` | blocks | optional, default 1.5: the entity position tolerance |
| `lamp` | `name x y z` | `gallery`, at least one, at most 16: a redstone lamp whose pulses are followed during the steps |
| `zone` | `name x1 y1 z1 x2 y2 z2` | `gallery`, any number: a box whose projectiles on disk are counted apart (the first zone holding a projectile wins) |
| `site` | `x y z` | `craters`, at least two: an explosion centre (the TNT block) |
| `rings` | 1..=16 | `craters`, optional, default 8 |
| `stand` | `x y z` | `living`, one per player (at most 8) |
| `seconds` | 1..=3600 | `living`, required |
| `health_tolerance` / `food_tolerance` | number | `living`, optional, defaults 3 and 2 |

Every build, site and the area must lie within `view distance - 1` chunks of the observer's
chunk (`living`: of the first stand).

### `mobs`: mob scenarios, compared statistically (M11a)

```sh
worldlab mobs --scenario crates/plank-worldlab/scenarios/mobs/pasture.txt          # ten runs of 300 s per server
worldlab mobs --scenario crates/plank-worldlab/scenarios/mobs/siege.txt --runs 1 --seconds 30   # smoke
```

Mobs draw from randoms Paper and Plank do not share, so a mob scenario is compared only as
distributions. It runs `--runs` times (the scenario's `runs`, ten) on a throwaway Paper and on
Plank in-process, interleaved, each time on a fresh server, at real time with scripted clients
standing in the area (mobs only act in chunks a player keeps ticking). Every `snapshot`
seconds the run saves (`save-all flush`) and reads the entity chunks back, so the same
snapshot of the tagged mobs (position, saved scalar keys, carried items) and a census of the untagged
entities (newborns, items by id, orbs) exists for both servers. The format and every metric
are described in the module documentation of `src/mobs.rs`. The comparison prints every
number as a note; a run exits with 1 when a test fails:

| Category | Test |
|---|---|
| `mobs.mean` | scalar metrics (survivors, per-run mean displacement, walked distance and time to target, arrived share, drops, newborns, hurt events and damage, a watched block broken): the means over the runs within 3 pooled standard deviations plus the metric's floor |
| `mobs.distribution` | pooled per-mob distributions: Kolmogorov-Smirnov distance within `1.95 sqrt((n + m) / (n m)) + ks_floor` (at least 5 values per side); heat maps (shares per cell): total variation distance of the mean maps within `heat_tv` |
| `mobs.tps` | Plank's game ticks per second may not be below Paper's by more than 3 pooled standard deviations plus `tps_floor` (one-sided) |

Shipped scenarios (`scenarios/mobs/`), each ten runs per server, with their floors in the file:

| Scenario | Setup | Compared |
|---|---|---|
| `pasture` (300 s) | cows, cows in love and hens (staggered egg timers) in a fenced 20 x 20 field, a creative observer outside | heat maps of cows and of a hen group, displacement and travel, survivors, newborn cows and orbs from breeding, egg units |
| `siege` (180 s) | zombies, husks (can break doors) and bow skeletons around a plank room with a door holding a survival player, hard, night, `mob_griefing`; sunrise at 90 s | survivors at 90 s and at the end (burn deaths), door broken, hurt events and damage, drops, arrival at the door |
| `maze` (120 s) | a generated 9 x 9 maze of closed fence gates (1.5 blocks tall: not jumpable, but the player is seen over them), eight zombies in one corner, an immune survival player in the centre | arrived share (one minus it is the stuck rate), time to target, displacement and travel, heat map |
| `herd` (120 s) | 40 cows, 30 chickens and 20 armadillos near an immune survival player, 30 cows 70 blocks away (beyond the activation range); the player jumps into the armadillos at 20 s and out at 60 s | `perf.tps`, displacement and travel of near and far cows, armadillo `state` values (roll-up rate), survivors |
| `storm` (150 s) | a thunderstorm over a fenced field with pigs, creepers and one lightning rod ringed by wool, a survival player under a roof; bolts summoned on the rod and away from it | strikes per minute and at the rod, charged creepers, zombified pigs, burned wool, survivors, hurt events (per-run means) |
| `dragon_fight` (180 s) | the end arena staged in the flat world: end stone, the won fight's exit portal, egg and gateway, four end crystals healing an ender dragon, three immune stands; the crystals are destroyed at 90 s and player hits kill the dragon | crystals and dragon `alive_time` and `destroyed`, survivors at marks, dragon displacement and travel, portal/egg/gateway watchers, player damage |
| `deep_dark` (180 s) | a roofed deepslate chamber with a sculk field, a catalyst, a sensor wired to TNT, a shrieker the bot steps on (four warnings summon a warden) and cows dying with player credit | `census.minecraft:warden.max`, the sculk block count, the TNT watcher, survivors at marks |
| `wither_build` (180 s) | a nether stage with the wither's build pattern and a summoned wither, a tough stand and a survival victim; hits every 15 s | wither `alive_time` and `destroyed`, nether star in the census, skull census, victim hurt events and damage, pattern watchers |
| `farm` (300 s) | a 40 x 40 fenced farm with breeding pairs of cows, sheep, pigs, horses, llamas, rabbits, chickens (staggered egg timers), foxes in their own pen, turtles by a pond and bees by a nest in a flower field, a creative player | births per minute per species, child ages and variants, egg units, the nest's honey level per state, deaths and lifetime of groups, displacement and travel |
| `pets` (240 s) | tamed sitting and standing wolves, cats and a parrot (owner set by NBT), a tough player teleported along a path every 20 s, wild skeletons, phantoms and creepers, at night | pet-to-owner distance, teleports per minute, sitting counts, survivors at marks, phantom and creeper lifetime, drops |
| `rails` (240 s) | a powered rail loop with a detector rail, two minecarts, a pig-carrying minecart, a hopper minecart draining a chest, two boats on a pond | lap time, position bins, hopper cart item units, collision pairs, displacement and travel |

Floors and limits (defaults; every scenario file may override them with the keys of the same
name): `count_floor` 2 mobs or items, `disp_floor` 2 blocks, `travel_floor` 8 blocks,
`time_floor` 5 s, `share_floor` 0.15, `ks_floor` 0.10, `heat_tv` 0.30, `tps_floor` 2 ticks per
second, `damage_floor` 4 health points. The report folder also holds `metrics.txt`, the
derived metrics of every run. With fewer than three runs the standard deviations are
unreliable and only the floors judge.

#### Sharding the statistical scenarios

The runs of `mobs` and `spawning` are independent, so a ten-run scenario can be spread over many machines:

```
worldlab mobs --scenario S.txt --server paper|plank|both --run-range 3..5 --emit-shards --out DIR
worldlab mobs merge --scenario S.txt DIR...        # the same for `spawning`
```

A process executes only the selected `(server, run)` pairs; a run keeps its number from the full sequence, so a
run gives the same result alone or inside the full sequence. Every executed run writes `shard-<server>-<run>.txt`
(its raw metrics, floats written exactly) to `--out`, and `--emit-shards` also prints it as a
`WLSHARD-BEGIN <name>` / `WLSHARD-END` log block (gzip and base64 on one line). `merge` loads every shard file
of the given directories, refuses a mix (another scenario, game seconds, view distance or build; a repeated run;
a server without all of runs `1..=N`) and runs the ordinary comparison, so `metrics.txt`, the report and the
verdict equal those of an unsharded run over the same runs. A shard's build identity is `WORLDLAB_BUILD` or the
git tree id of its checkout.

#### Sprint pace and cached Paper runs

`--pace sprint` (on `mobs` and `spawning`) advances game time with `/tick sprint` instead of waiting 50 ms per
tick: after the setup the game is frozen (`/tick freeze`), and between snapshots it sprints to the next game tick
of the grid `g0 + k * interval` (the snapshots sit on that grid in both paces) and stops frozen again, so a snapshot
sees one exact tick and a 240 s scenario takes as long as the servers need to tick 4800 times. Every metric is on
game ticks; `perf.tps` (ticks per wall-clock second) is not derived, so the tick-rate test is skipped, and a
sprinted run is not a speed measurement. A scenario with a wall-clock driver (`trade` lines in `mobs`, `walk` in
`spawning`) cannot sprint and runs in real time (a line says so). The shard header records `pace: sprint` and a
merge refuses to mix paces.

`merge --paper-cached` accepts Paper's shards from another build of Plank than Plank's own (they must still agree
on scenario, game seconds, view distance and pace, and the builds must agree within each server), so Paper's runs
can be taken from an earlier lab and only Plank re-run.

### `spawning`: natural spawning, despawn, slime chunks and spawners (M11b)

```sh
worldlab spawning --scenario crates/plank-worldlab/scenarios/spawning/plains_night.txt --out target/worldlab/docker-spawning-plains_night
worldlab spawning --scenario crates/plank-worldlab/scenarios/spawning/spawner.txt --runs 1 --seconds 60   # smoke
```

Both servers run on one Paper-generated normal world with a fixed seed (structures off). The
builder starts a fresh Paper on the seed, asks it where the scenario's biome is (`locate biome`),
pregenerates a square around that point, deletes the animals generation placed, puts the stands
on dry land there and, for `despawn` and `spawner`, builds what the mode needs on a frozen Paper
(zombies in distance bands, a walled room with a spawner). The world stays in `--out` and is
reused when the same folder is given again. Runs are interleaved, each on a fresh copy of the
world: Paper in a throwaway container, `plank` as a child process (built with cargo next to
`worldlab` when missing; `--plank-bin` overrides). Creative bot players join and are teleported
onto their stands. Metrics, comparators and floors are described in the module documentation of
`src/spawning.rs`; kinds Plank does not simulate yet are reported as notes, never judged.

| Scenario | Setup | Compared |
|---|---|---|
| `plains_night` (300 s) | two players 192 blocks apart on plains at midnight, natural spawning only | census per category and kind, caps, spawn distances, lifetimes |
| `forest_day` (600 s) | one pacing player in a forest at midday | the same |
| `despawn` (240 s) | 30 zombies in each of three bands (near, soft, hard range) around a still player, spawning off | survivors per band over time, lifetimes |
| `slime_chunks` (600 s) | one player in a swamp at midnight under a full moon | slime count, size shares and distribution, in-slime-chunk share (reported) |
| `spawner` (600 s) | a default zombie spawner in a closed room, a player 12 blocks away, the room cleared every 100 s | events, first event, bursts, intervals |

Each scenario file explains its floors. Like `bench`, it needs Docker and release builds
(`cargo run --release -p plank-worldlab -- spawning ...`).

### `bench`: tick time of Plank and Paper with many mobs (M11a)

```sh
worldlab bench world --scenario crates/plank-worldlab/scenarios/bench/mobs.txt --out target/bench
worldlab bench run --bench target/bench --server paper --machine my-box --out target/bench/results
worldlab bench run --bench target/bench --server plank --machine my-box --out target/bench/results
worldlab bench report target/bench/results
```

Run it from the workspace (the Paper runtime cache is looked up under the target folder) with
release binaries: `bench run --server plank` starts the `plank` executable next to `worldlab`
(`cargo build --release -p plank-worldlab -p plank-server`; `--plank-bin` overrides it). Linux
only (`/proc` gives CPU time and RSS). Set `PLANK_PAPER_AOT=off` so Paper starts without the
JDK AOT cache on every machine.

`bench world` builds the world once, by Paper: it pregenerates the scenario's square of noise
terrain, deletes the animals Paper's generation placed, plans the bots and mobs on the terrain
(seeded; each bot's line moves up to 8 blocks from its grid point towards land; `--plan-only`
prints a land map of the square and writes only the plan), summons every mob frozen with
`PersistenceRequired` and the tags `bench`, `bench_<index>` (an NBT argument, so no random
equipment, babies or jockeys), and saves `<out>/world` with `<out>/bench-plan.json`. Copy that
folder to every machine: both servers load these chunks and these mobs from these files.

`bench run` measures one server on a fresh copy: Paper in a throwaway container (the cached
build, `MEMORY` from the scenario as `-Xms`/`-Xmx`, the image's default JVM flags) reached at the
container's bridge address, or `plank` as a child process on loopback, with the same
`server.properties` values (view and simulation distance, `max-players`, no spawn protection,
flight allowed, compression threshold 256, no nether or end). It applies the scenario's game
rules, time, weather and difficulty, joins the bots one by one (lean clients from
`plank_testkit::bench_bot`: creative, teleported onto their stand, 64 of their tempt item),
lets them pace their lines, waits `warmup` seconds and then takes `windows` samples of
`/tick query` at 100-game-tick boundaries (the mean and P50, P95 and P99 of the last 100 tick
durations, which both servers measure the same way); the window also ends after `max_window`
seconds once it holds two samples. CPU time and RSS of the server process come from `/proc`.
After the window it saves and reads the entity chunks back for the sanity checks. Each run
writes `<out>/<server>-<machine>-<unix time>.json`; `bench report` prints one row per machine
and server (means over runs) and the Plank/Paper ratios.

| Key | Values | |
|---|---|---|
| `kind` | `mobs` or `explore` | optional, default `mobs`: many mobs, or bots walking outward through fresh terrain |
| `walk_ticks` | client ticks | `explore`: how long the bots walk (six 100-tick samples at 600) |
| `bots` | count | `explore`: bots in all (default: `grid * grid`) |
| `seed`, `placement_seed` | integer | world seed (required), seed of the planner |
| `center`, `radius` | `x z`, chunks | grid centre (blocks); pregenerated square around its chunk |
| `grid` | `n spacing` | `n` x `n` bots, `spacing` blocks apart |
| `walk` | `length speed` | each bot paces `length` blocks along +x at `speed` blocks per tick |
| `wanderers` | `count species...` | spread over the cells, species in turn, at least `wander_min` blocks from the bot's line |
| `pathers` | `per-bot species=item...` | per bot, pairs in turn by bot; the bot holds the item |
| `pather_ring` | `min max` | pathers' distance from the bot's line |
| `view_distance`, `simulation_distance`, `memory` | | both servers; Paper's heap |
| `warmup`, `windows`, `max_window` | seconds, samples, seconds | the measurement |
| `rule`, `time`, `weather`, `difficulty` | as the commands | applied when the world is built and at every run |

Sanity checks in each result: tagged mobs at the start and the end (`missing` counts despawned
or dead ones), counts per species, entities that were not summoned (items by id), mean
displacement of wanderers and pathers, the pathers' mean distance to their bot's line at the
start and the end and the share within the tempt range, and the share of mobs within the
32-block activation range of a bot. Paper also answers `execute if entity @e[tag=bench]` before
and after the window (Plank has no `execute if` yet).

### `load`: tick time under a scaled contraption

```sh
# The server is started by the caller (pinned to its CPUs); load drives it over RCON.
worldlab load --scenario crates/plank-worldlab/scenarios/bench/load/load-tnt-field.txt \
  --rcon-password pw --pid "$SERVER_PID" --server plank --machine my-box \
  --window 100 --warmup 5 --out target/load/plank.json
```

Applies the scenario's rules and settings frozen, force-loads its area, places its builds
(`setblock … strict` / `fill … strict`), fires its trigger, then steps the scenario in
`--window` game-tick windows and reads `/tick query` after each. It writes MSPT mean/p50/p95/p99,
TPS, CPU milliseconds per tick and RSS as JSON. The scenario is the `ticks` format; the scaled
copies of the shipped redstone/entity scenarios are in `scenarios/bench/load/`. Linux only.

### `paper-cleanup`

```sh
worldlab paper-cleanup            # leftovers whose world lab process is gone
worldlab paper-cleanup --force    # also containers of runs still in progress
```

Removes containers labelled `plank.worldlab` (and their volumes), e.g. after
`--keep-container` or a killed run. A container whose owner process (label
`plank.worldlab.pid`) is still running belongs to a live run and is skipped unless `--force`.
The long-lived `plank-paper-reference` and `plank-paper-terrain` containers are never touched.

## Output

```text
<out>/paper/world/...            Paper's world (paper-gen)
<out>/paper/worldlab-paper.json  how it was produced
<out>/plank/                     Plank's normalized dump (plank-gen)
<out>/report.md                  summary, stages, per comparison: categories and examples
<out>/report.json                the full machine-readable report
<out>/report.html                the same, plus a chunk map per comparison
```

Differences are grouped by category (`blocks.state`, `biomes.biome`, `heightmap.*`,
`light.sky.state`, `light.block.level`, `chunk.only_left`, ...), each with a count, the chunks
affected and the first `--max-examples` concrete examples (chunk, block position, Paper value,
Plank value).

The saved tick lists (M9 design D23) are compared per chunk as ordered lists of
`(id, position, delay, priority)`, entry by entry at the same list position:

| Category | Counts |
|---|---|
| `ticks.block` | an entry of `block_ticks` that differs from the other side's at the same position in the list, or that the other side lacks |
| `ticks.fluid` | the same for `fluid_ticks` |
| `ticks.block.random_delay` | M9b D3: a `block_ticks` entry of a random-delay type (fire and soul fire 30..39, coral 60..99, frosted ice 60..120 and 20..40, eyeblossom cascades 5..46: the unseeded level random on both servers) that differs from the other side's only by its delay, both delays between 0 and the type's longest; a chunk's list holding such an entry is compared as a multiset (different draws reorder the saved queue). Known by the built-in pin `known::RANDOM_DELAY` |
| `ticks.fluid.stale_lava` | a `fluid_ticks` entry that differs only by D23's excused delay: a `flowing_lava` tick on a cell its own tick raised and `onPlace` converted (cobblestone, obsidian or basalt on both sides), delays 30 and 120 (the level random, spike SP1). Known by the built-in pin `known::STALE_LAVA` |

Examples show both entries (`minecraft:water (3, -60, 4) t=5 p=0`) and the list position, and
say when two lists hold the same entries in another order. A chunk a side holds but cannot compare (not `minecraft:full`, unreadable, a
`DataVersion` other than 26.3's, a malformed packet) is `chunk.skipped`, counted once per side,
so chunks dropped on both sides never disappear from the verdict.

## Exit status

| Code | Meaning |
|---|---|
| 0 | everything compared is equal or a known difference |
| 1 | an unknown difference, a comparison that compared nothing (`NOT_COMPARED`), or a stage failed (see `errors` in the report) |
| 2 | the command could not run (bad arguments, Docker unavailable, ...) |
| 130 | interrupted (Ctrl+C, closing the console); its containers were removed first |

## Known differences

Categories listed in the `## World lab` table of `docs/known-differences.md` are labelled
"known" instead of failing:

```markdown
| Scope | Category | Reason | Status |
|---|---|---|---|
| net | `chunk.only_left` | Example: chunks Paper sends outside the awaited squares | — |
```

`Scope` is `disk`, `net` or `*`; `Category` is a token from the report. Add a row
only after a real run, with the reason the difference is expected.

The tick lists are the exception: a row for `ticks.block` or `ticks.fluid` never makes the
whole list known. A `ticks.fluid` row (or one for `ticks.fluid.stale_lava`) documents D23's
stale-lava rule and labels only the `ticks.fluid.stale_lava` entries, and a
`ticks.block.random_delay` row (or one for `ticks.block`) documents M9b D3's random-delay rule
and labels only the `ticks.block.random_delay` entries; without such a row the built-in pin
labels them.

## Containers and cleanup

Every container is removed when its command finishes, also on errors, panics and Ctrl+C. Only
`--keep-container` leaves it behind (stopped, after `paper-gen`; running, after a failed
start), printing its ports and RCON password; `worldlab paper-cleanup` removes it later.

Containers publish their game and RCON ports on `127.0.0.1` only, carry their owner's process
id (`plank.worldlab.pid`) and are tracked by container id, so a name reused by another run is
never touched. A process killed outright (no Ctrl+C handler runs) leaves its containers behind:
the next world lab start removes those whose owner is gone (kept ones excepted), and a leftover
server stops itself after two hours without players.

See `docs/testing.md` ("World lab") for how the world lab fits the rest of the test suite.
