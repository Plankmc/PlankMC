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
entities) and compared by `diff`. Reports are written as Markdown, JSON and a self-contained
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
```

`paper-gen` + `plank-gen` + `compare-disk` + `compare-net`, into one directory (default
`target/worldlab/<YYYYMMDD-HHMMSS>/`, or `--out DIR`). A failing stage is recorded in the report
and the independent stages still run. The Paper "play" container of the network comparison is
started first, so that its startup overlaps the disk stages, and is removed at the end.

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
Plank value). A chunk a side holds but cannot compare (not `minecraft:full`, unreadable, a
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
