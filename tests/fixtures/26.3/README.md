# Golden fixtures for Minecraft 26.3

Real data written by **Paper 26.3-251-da964e3** (protocol 777, DataVersion 5023), cut down to
what the M3 (Anvil worlds) and M4 (multiplayer packets) tests need; the M6 command packets (`m6/`)
and the M7 packets (`m7/`) come from **Paper 26.3-252** (same protocol), the M9 packets (`m9/`)
from **Paper 26.3-256**, `m9/java_hash_cases.txt` from the JDK 25 collections,
`m9b/climate_cases.txt` from the official 26.3 server jar (Plank's climate probe) and the M9b
particles (`m9b/level_particles.*`) from **Paper 26.3-257**, and the M10 entity, living and combat packets
(`m10/x1/`, `m10/x2/`, `m10/x3/`) from **Paper 26.3-258**. The whole folder stays under 578 KiB:
450 KiB, plus 64 KiB added in M9 for `m9/` and 64 KiB in M9b for `m9b/`
(`cargo xtask fixtures verify` enforces it).

Rules:

- **Never open a fixture in place.** Tests copy what they read through the code under test
  (`plank_testkit::fixtures::copy_to_temp`), so a bug that pads a region, rotates `level.dat` or
  renames a player file can never change a committed fixture.
- **Never edit a fixture by hand.** Fixtures are regenerated with the pipeline below and checked
  against `MANIFEST.json` (size, SHA-256, kind, source) by the CI policy job.
- **Comparisons follow the comparison policy** (`docs/testing.md`): compounds are maps, lists are
  ordered, Paper's on-disk key order is hash order and is never compared.

## Pipeline

Making fixtures is a one-off; checking them runs in CI.

1. **Stage** raw inputs in `target/fixture-staging/` (needs Docker):
   `cargo nextest run -p plank-testkit --features docker --test fixture_pull --run-ignored only`
   (set `PLANK_REFERENCE_DIR` when the gitignored `reference/` folder is not in the workspace);
   the M6 command packets are staged by
   `cargo nextest run -p plank-testkit --features docker --test paper_commands --run-ignored only -j 1 stage_m6`;
   the M7 packets by
   `cargo nextest run -p plank-testkit --features docker --test paper_m7 --run-ignored only -j 1`;
   the M9 packets and hash-order cases by
   `cargo nextest run -p plank-testkit --features docker --test docker --ignore-default-filter --run-ignored only -E 'test(/^paper_m9::/)'`.
2. **Select** chunks by hand in `SELECTION.json`: exact coordinates and a reason per entry.
3. **Cut** with `cargo xtask fixtures extract` (records, copies, derived files) and
   `cargo xtask fixtures repack` (small regions); both rewrite `MANIFEST.json`.
4. **Check** with `cargo xtask fixtures verify`: every manifest entry matches, no file is
   unlisted, every fixture is described here, the folder fits the budget.

xtask and `plank_testkit::world_scan` parse regions and records with readers of their own, so the
fixtures never depend on the code they test.

## Provenance

| Staging folder | Made from (Paper 26.3-251-da964e3, `itzg/minecraft-server:java25`) |
|---|---|
| `reference/` | `plank-paper-reference:/data/world` after RCON `save-all flush`, copied with `docker cp` (the long-lived container is only read). Classic superflat, seed 1234567890, structures off, view distance 10; joined by the M2 differential tests (`DiffJoin`, `DiffConfig`, `DiffFull`) and five bots that died (`Bot00`..`Bot04`) |
| `S/` | snapshot S: `plank-paper-terrain:/data/world` (normal terrain, seed 1234567890, structures on, view distance 6) flushed and copied, then settled in a throwaway (`world_scan::settle`: `random_tick_speed 0`, `mob_griefing false`, `tick freeze`, `forceload add -128 -128 127 127` until every chunk of [-10, 9]² is FULL and two scans 10 s apart are identical, `forceload remove all`, clean stop) |
| `compression/<name>/` | four throwaway flat servers with `region-file-compression=gzip\|deflate\|none\|lz4`, `forceload add 0 0 0 0`, `save-all flush`, clean stop |
| `lz4/` | `xtask/fixtures/Lz4Gen.java gen` run in a throwaway `eclipse-temurin:25-jdk` with `lz4-java-1.10.1.jar` from the Paper runtime cache (`libraries/at/yawk/lz4/lz4-java/1.10.1/`) |
| `lz4-research/` | `reference/m3-research/anvil-region/lz4test/out.lz4b`, made by the research Lz4Gen; the regenerated `lz4/lz4java_200000.lz4b` is byte-identical |
| `probe/` | `reference/m3-research/be-update-tags/out`: a throwaway superflat Paper server where 15 block entities were placed in chunk (0,0) with RCON, a client joined and captured the chunk packets, the same 15 were placed at x+16 while connected, then two sherd pots; `save-all flush` |
| `m4/` | `reference/m4-research/paper-capture.txt`: a throwaway flat Paper 26.3 (view distance 4) where Alpha was online, Bravo joined, walked 4 × 0.3 blocks with `client_tick_end`, chatted "hello" and quit; every clientbound play packet listed as `<index> <name> <body length> <hex of the first 400 body bytes>`, section `A` (what Alpha received from index 262 on) and section `B` (Bravo's whole play phase) |
| `m6/` | `plank-testkit` `tests/paper_commands.rs` `stage_m6_command_fixtures`: a throwaway flat Paper 26.3-252 (offline, view distance 2, no mobs) with `ops.json` listing Bravo at level 2; non-op Alpha joined, Bravo joined, RCON `op Alpha`, then Alpha requested suggestions and ran commands while Bravo stayed online. Every staged body is a file of its own plus `capture.txt` (hex and decoded summary of each) and `analysis.txt` (tree structure) |
| `m7/` | `plank-testkit` `tests/paper_m7.rs` `capture_m7`: a throwaway flat Paper 26.3-252 (offline, view distance 4, simulation distance 2, `spawn-protection=0`, no mobs); Alpha and Bravo joined, then Alpha placed, dug, clicked, opened containers and used the recipe book while Bravo watched; one folder per step with every body each player received, plus `capture.txt` and `notes.txt` |
| `m9/ticks/` | `plank-testkit` `tests/paper_m9.rs` `capture_m9_ticks` (spikes S1, S7): a throwaway flat Paper 26.3-256-1eda666 (offline, view and simulation distance 4, `spawn-protection=0`, no mobs, `random_tick_speed 0`, `ops.json` with Alpha at level 4) started through `plank_testkit::tick_cases`, frozen before Alpha and Bravo joined; redstone contraptions built with RCON, then frozen steps (`tick step 1`), a note block click, lever clicks with and without `neighbor_updates` subscriptions; one folder per step with every body each player received (at most five `debug/event`s per step), plus `capture.txt`, `notes.txt` and `report.txt` |
| `m9/java_hash/` | `plank-testkit` `tests/paper_m9.rs` `java_hash_cases` (spike S6): `xtask/probe/JavaHashCases.java` run with `java --add-opens java.base/java.util=ALL-UNNAMED` in a throwaway `eclipse-temurin:25-jdk` (Java 25.0.5) |
| `m9b/climate/` | `cargo xtask extract-data --probe-only` (M9b D36): `xtask/probe/ClimateCases.java` run next to the data probe in `eclipse-temurin:25-jdk` against the cached official 26.3 server jar (ADR 0013); `xtask/src/probe.rs` checks its shape and stages it |
| `m9b-world/eyeblossom/` | `plank-testkit` `tests/paper_m9b_world.rs` `s5_eyeblossom` (M9b spike S5): a throwaway flat Paper 26.3-257 (offline, view and simulation distance 4, `spawn-protection=0`, no structures, no mobs) started through `plank_testkit::tick_cases`, frozen before Alpha joined; closed eyeblossoms placed with RCON at time 6000, then `time set 12600` (later 23500) with `random_tick_speed 64` until the first flip and 0 after it; every `level_particles` and `sound` body Alpha received in the flipping steps |
| `m10-x3/bodies/` | `plank-testkit` `tests/paper_m10_combat.rs` (M10 spikes S16–S21, X3): throwaway flat Paper 26.3-258 servers (offline, view and simulation distance 4, `spawn-protection=0`, no structures, no mobs, difficulty normal, `natural_health_regeneration false`) started through `plank_testkit::combat_cases`; three to five operators (Attacker, Victim, Observer, Sweeper, Outsider) placed with RCON `tp` at exact positions and rotations, then attacks, punches, interacts, hotbar changes, sprinting and `/damage` in real time (players are never frozen); each staged body is the `nth` body of one packet a player received during one action, plus one report per spike (`s16_pvp_hit.txt` … `s21_damage.txt`) |
| `m10-x2/bodies/` | `plank-testkit` `tests/paper_m10_living.rs` (M10 spikes S9–S15, X2): throwaway flat Paper 26.3-258 servers (offline, view and simulation distance 4, `spawn-protection=0`, no structures, no mobs, difficulty normal, `natural_health_regeneration false`) started through `plank_testkit::tick_cases::TickServer`; Alpha (and Bravo watching) joined as operators and were scripted in real time with `plank_testkit::living_cases` (players are never frozen): kills, respawns, falls by move packets, contact scenes, effects and eating; each test staged every living-packet body per case (`<test>/<case>/<player>.<index>.<packet>.bin`) and its report (`<test>.txt`); the chosen bodies were copied to `bodies/<packet>.<case>.bin` |
| `m10b/x1/` | `plank-testkit` `tests/paper_m10b_projectiles.rs` (M10b spikes, X1): throwaway flat Paper 26.3-259 servers (offline, view and simulation distance 4, `spawn-protection=0`, no structures, no mobs, difficulty normal, default Paper configuration) started through `plank_testkit::tick_cases`, frozen before the players joined; projectiles summoned with exact `Motion` between ticks or thrown and shot by scripted players in real time, then frozen steps; `s1/trajectory.<name>.txt` lists `Pos` and `Motion` read after every step with a `tellraw` `nbt` component; every staged body is `<packet>.<test>.<n>.<player>.bin` in `target/fixture-staging/m10b/x1/<test>/` |

A throwaway's clean stop is detected by Paper's `All RegionFile I/O tasks to complete` line:
26.3 no longer logs vanilla's `ThreadedAnvilChunkStorage: All dimensions are saved`.

## Fixtures

### Chunk records (`chunks/`)

Each file is one region record exactly as stored: `[length u32 BE][compression id][payload]`.
The name is `<world>.<status>.<x>.<z>`.

| Fixture | Cut from (staging) | Why |
|---|---|---|
| `chunks/flat.full.0.0` | `reference/…/overworld/region/r.0.0.mca` (0, 0) | Paper's classic flat FULL chunk at the origin: trusted Starlight light (sky states 2 at Y -4/-3, state 1 at Y -5), four 37-long FINAL heightmaps, empty ticks and structures; GP1 compares it with `FlatGenerator::classic()` |
| `chunks/flat.full.0.-2` | `reference/…/overworld/region/r.0.-1.mca` (0, -2) | two player edits (grass_block became dirt at (9,-61,4) and (14,-61,9)): FULL chunks are loaded from disk, never regenerated |
| `chunks/flat.initialize_light.13.0` | `reference/…/overworld/region/r.0.0.mca` (13, 0) | proto at status `initialize_light`: all six heightmaps (FINAL and `_WG`), an empty `entities` list, no light keys and no `isLightOn` |
| `chunks/flat.biomes.15.0` | `reference/…/overworld/region/r.0.0.mca` (15, 0) | proto at status `biomes`: only the `_WG` heightmaps, all-air sections |
| `chunks/flat.structure_starts.16.0` | `reference/…/overworld/region/r.0.0.mca` (16, 0) | proto at the lowest stored status, `structure_starts`, empty starts and References |
| `chunks/nether.full.0.0` | `reference/…/the_nether/region/r.0.0.mca` (0, 0) | the only FULL nether chunk: every palette entry is a bare String (default states only), 10 lava fluid ticks with `t`, block light at light indices 1..8, no sky light (GP6) |
| `chunks/nether.proto.1.0` | `reference/…/the_nether/region/r.0.0.mca` (1, 0) | nether proto at status `initialize_light`: mixed palettes (`{id, properties}` compounds next to wrapped Strings), 13 lava fluid ticks, an `entities` list, `_WG` heightmaps |
| `chunks/end.full.0.0` | `reference/…/the_end/region/r.0.0.mca` (0, 0) | the only FULL end chunk: sky light Init at Y 3/4 and Uninit below, no block light (GP6) |
| `chunks/terrain.full.2.1` | `S/…/overworld/region/r.0.0.mca` (2, 1) | largest block palette of S (47 entries in one section, 6 bits on disk), mixed palettes with 48 `{id, properties}` entries, water and leaves |
| `chunks/terrain.full.-9.4` | `S/…/overworld/region/r.-1.0.mca` (-9, 4) | river and sparse jungle: water and leaves, so `WORLD_SURFACE`, `MOTION_BLOCKING` and `MOTION_BLOCKING_NO_LEAVES` all differ |
| `chunks/terrain.full.0.-8` | `S/…/overworld/region/r.0.-1.mca` (0, -8) | most biomes in one chunk (beach, jungle, lukewarm_ocean, lush_caves) and a dungeon: 3 block entities (chests and a mob_spawner) |
| `chunks/terrain.full.9.-10` | `S/…/overworld/region/r.0.-1.mca` (9, -10) | a structure start and References (`ocean_ruin_warm`) and a `brushable_block` block entity |
| `chunks/terrain.proto_structures.10.-12` | `S/…/overworld/region/r.0.-1.mca` (10, -12) | proto (status `terrain`) from the ring outside the forceload square with a non-empty structure start and References (`shipwreck`): GP8 proto replacement keeps them |
| `chunks/probe_be.full.0.0` | `probe/world/r.0.0.mca` (0, 0) | 16 block entities placed with RCON (signs, banners, beacons, pots, spawner, campfires, chest, hanging sign, and the sherd pot at (13,-60,10)) |
| `chunks/probe_be.full.1.0` | `probe/world/r.0.0.mca` (1, 0) | the same 15 block entities placed while a client was connected, plus the sherd pot at (29,-60,10) |
| `chunks/compression/gzip.full.0.0` | `compression/gzip/…/region/r.0.0.mca` (0, 0) | FULL flat chunk with `region-file-compression=gzip` (id 1) |
| `chunks/compression/zlib.full.0.0` | `compression/zlib/…/region/r.0.0.mca` (0, 0) | FULL flat chunk with `region-file-compression=deflate` (id 2) |
| `chunks/compression/none.full.0.0` | `compression/none/…/region/r.0.0.mca` (0, 0) | FULL flat chunk with `region-file-compression=none` (id 3) |
| `chunks/compression/lz4.full.0.0` | `compression/lz4/…/region/r.0.0.mca` (0, 0) | FULL flat chunk with `region-file-compression=lz4` (id 4, LZ4Block) |

Palettes: 26.3 writes a default block state as a bare String and any other state as
`{id, properties}`; a palette that mixes both is a heterogeneous list, stored as a list of
compounds where each String is wrapped as `{"": "<id>"}`.

### Region files (`region/`)

| Fixture | Copied from | Why |
|---|---|---|
| `region/entities.r.0.0.mca` | `reference/…/overworld/entities/r.0.0.mca` | a real region exactly as Paper left it while running: unpadded (41752 bytes), stale tails after records, a cleared slot (1,1) whose timestamp is kept; it must stay byte-identical after open, read and close |

### LZ4Block streams (`lz4/`)

| Fixture | Source | Why |
|---|---|---|
| `lz4/lz4java_200000.lz4b` | `lz4-research/out.lz4b` | lz4-java stream of `pattern(200000)`: four LZ4 blocks (token `0x26`) and the end mark |
| `lz4/lz4java_raw.lz4b` | `lz4/lz4java_raw.lz4b` | lz4-java stream of `xorshift32(65536, 0x12345678)` followed by `pattern(4464)`: a RAW block (token `0x16`), an LZ4 block and the end mark |

Tests regenerate the inputs (they are not fixtures):

- `pattern(n)[i] = (byte) ((i * 7) % 13 + (i / 1000))`
- `xorshift32(n, seed)`: a 32-bit `x = seed`; for each byte `x ^= x << 13; x ^= x >>> 17;
  x ^= x << 5;` then emit the low byte of `x`.

Streams use lz4-java's defaults: 64 KiB blocks, `XXHash32` checksums with seed `0x9747B28C`
(masked with `0x0FFFFFFF`).

### Block-entity probe (`block_entities/`)

| Fixture | Source | Why |
|---|---|---|
| `block_entities/probe_be.update_tags.json` | `probe/capture2.json`, trimmed to `x, y, z, packed_xz, type, type_id, raw_hex` | Paper's wire update tags (GP3): 31 block entities from the chunk packets of chunks (0,0) and (1,0); `be_data` holds the block_entity_data packet of the pot at (29,-60,10), placed after the last join. `raw_hex` is the network NBT (nameless root; `00` is an empty optional) |
| `block_entities/probe_be.saved.nbt` | the `block_entities` lists of `probe/world/r.0.0.mca` chunks (0,0) and (1,0), verbatim | the 32 saved block-entity compounds as uncompressed NBT `{DataVersion, chunks:[{xPos, zPos, block_entities}]}` |
| `block_entities/probe_be.rcon.txt` | `probe/setA.txt` + `probe/setB.txt` + `probe/setC.txt` | the RCON commands that built the probe; the pot at (13,-60,10) came from the setC command at x = 13 (`probe-server.log` 22:03:01) |

### Packet bodies (`m4/`)

Each file is one clientbound play packet body exactly as Paper sent it, without the packet id
or length prefix (`capture_packet` in `SELECTION.json`: `<file>#<section>:<index>`; only bodies
listed completely in the capture are used). Every one must decode into its Plank packet struct
and re-encode to the same bytes (`crates/plank-protocol/tests/packet_golden.rs`).

| Fixture | Cut from (`m4/paper-capture.txt`) | Why |
|---|---|---|
| `m4/bundle_delimiter.bin` | `A:266` | the empty body that opens Bravo's pairing bundle |
| `m4/add_entity.player.bin` | `A:267` | player Bravo (type 159) at its current position, zero LpVec3 velocity, zero angles (Paper patch 0031) |
| `m4/add_entity.velocity.bin` | `B:95` | a mob with a non-zero 6-byte LpVec3 velocity (scale 1) |
| `m4/set_entity_data.player.bin` | `A:268` | a fresh player: index 9 health FLOAT 20.0, index 16 skin parts BYTE 0x7f |
| `m4/set_entity_data.mob.bin` | `A:278` | a mob: FLOAT, BYTE and INT values |
| `m4/update_attributes.player.bin` | `A:275` | a fresh player in Paper's map order: ids 8 (4.5), 26 (0.1), 13 (3.0), no modifiers |
| `m4/update_attributes.mob.bin` | `A:279` | a mob: two attributes, no modifiers |
| `m4/entity_position_sync.linear.bin` | `A:270` | LINEAR path, sent right after pairing (Paper patch 0031) |
| `m4/entity_position_sync.stepped.bin` | `A:285` | Bravo with a STEPPED path (one step, tick offset 2), on ground |
| `m4/move_entity_pos.player.bin` | `A:522` | walking Bravo: properties 3 (on ground, one step), tick offset 2, x delta 1229/4096 |
| `m4/move_entity_pos_rot.bin` | `A:289` | a mob: one stepped delta and packed yaw/pitch |
| `m4/move_entity_rot.bin` | `A:506` | a mob: `on_ground` before the packed angles |
| `m4/rotate_head.bin` | `A:290` | a mob's head yaw |
| `m4/remove_entities.bin` | `A:865` | Bravo quits |
| `m4/player_info_remove.bin` | `A:867` | Bravo quits |
| `m4/player_info_update.bravo.bin` | `A:265` | all actions (0xff) adding Bravo: no properties, no chat session, survival, listed, latency 0, order 0, hat |
| `m4/player_info_update.alpha.bin` | `B:24` | all actions adding Alpha for Bravo, latency 12 |
| `m4/player_chat.bin` | `A:643` | unsigned "hello" from Bravo: index 0, no signature, salt 0, chat type 1 (`minecraft:chat`), sender name as a plain NBT string (Paper) |
| `m4/system_chat.joined.bin` | `A:264` | yellow `multiplayer.player.joined` with Bravo's display name (insertion, `suggest_command` click, `show_entity` hover) in Paper's compound key order |
| `m4/system_chat.left.bin` | `A:868` | `multiplayer.player.left` with the same display name |
| `m4/waypoint.track_vec3i.bin` | `A:272` | TRACK Bravo, icon `minecraft:default`, VEC3I (8, -60, -9) |
| `m4/waypoint.update_vec3i.bin` | `A:541` | UPDATE Bravo with a VEC3I position |
| `m4/waypoint.untrack.bin` | `A:866` | UNTRACK Bravo (default icon, EMPTY) |
| `m4/waypoint.track_chunk.bin` | `B:19` | TRACK Alpha for Bravo with a CHUNK position (0, 0) |

Paper writes NBT compounds in the iteration order of a fastutil `Object2ObjectOpenHashMap`
(capacity 8, load factor 0.8), not in codec order; the text component encoder reproduces it, so
the system chat bodies are compared byte for byte.

### Command packets (`m6/`)

Each file is one clientbound play packet body exactly as Paper 26.3-252 sent it, without the
packet id or length prefix, copied from the staging folder `m6/`. Every one must decode into its
Plank packet struct and re-encode to the same bytes (`crates/plank-protocol/tests/packet_golden.rs`).
The trees are Paper's: they hold the `minecraft:` copies, Bukkit/Spigot/Paper commands and Bukkit's
`help`; tests compare the vanilla subtree (M6 design D4).

| Fixture | Why |
|---|---|
| `m6/commands.op0.bin` | level-0 tree on join (47 nodes, 30 roots; Paper does not grant `list` to non-ops) |
| `m6/commands.op2.bin` | level-2 tree on join from an `ops.json` entry (2535 nodes, 213 roots, 163 restricted) |
| `m6/commands.op4.bin` | level-4 tree resent after `op` while online (2540 nodes, same roots as level 2) |
| `m6/entity_event.op4.bin` | permission event 28 sent right before the resent tree |
| `m6/command_suggestions.gamemode.bin` | `/gamemode `: start 10, length 0, four modes, no tooltips |
| `m6/command_suggestions.tp.bin` | `/tp `: selectors (with tooltips), player names, `~` forms |
| `m6/command_suggestions.time_set.bin` | `/time set `: the four time markers as namespaced ids |
| `m6/command_suggestions.weather.bin` | `/weather `: clear, rain, thunder |
| `m6/system_chat.unknown_command.bin` | merged parse error for `/foo` (`command.unknown.command`, underlined input) |
| `m6/system_chat.incomplete_command.bin` | merged parse error for `/gamemode` (plain context, nothing underlined) |
| `m6/system_chat.bad_argument.bin` | merged parse error for `/gamemode bogus` (`argument.gamemode.invalid`, `...` prefix) |
| `m6/system_chat.trailing_data.bin` | merged parse error for `/tp ~ ~ ~ extra` (`command.unknown.argument`) |
| `m6/system_chat.long_input.bin` | merged parse error with a 10-character context window and `...` |
| `m6/system_chat.level0_kick.bin` | non-op running `/kick Alpha`: unknown command, whole input underlined |
| `m6/system_chat.setworldspawn.bin` | `commands.setworldspawn.success` with six arguments (ints x, y, z; floats yaw, pitch; dimension) |
| `m6/system_chat.spawnpoint.bin` | `commands.spawnpoint.success.single` with seven arguments (display name last) |
| `m6/system_chat.gamemode_self.bin` | `commands.gamemode.success.self` |
| `m6/admin_broadcast.setworldspawn.bin` | the grey italic `chat.type.admin` another op receives |
| `m6/admin_broadcast.spawnpoint.bin` | the same for `/spawnpoint` |
| `m6/admin_broadcast.gamemode_self.bin` | the same for `/gamemode creative` |

### Block, inventory, recipe and light packets (`m7/`)

Each file is one clientbound play packet body exactly as Paper 26.3-252 sent it, without the
packet id or length prefix, copied from the staging folder written by `plank-testkit`
`tests/paper_m7.rs` (`capture_m7`: Alpha acts, Bravo observes; the manifest `source` is the
staged `m7/<step>/<player>.<index>.<packet>.bin`). Every one must decode into its Plank packet
struct and re-encode to the same bytes (`crates/plank-protocol/tests/packet_golden.rs`);
stacks are measured and decoded with `plank-items`. The `container_set_slot.*` bodies come
from `/give` of one stack with components: Paper accepted the `plank-items` hashes of the first
thirteen from the scripted client (pinned by the golden test); the last five carry component
types of wave W2-E and are checked once `plank-items` models them. The spike answers are in
`reference/m7-research/spikes.md`.

| Fixture | Why |
|---|---|
| `m7/block_changed_ack.bin` | ack of the first prediction (sequence 1) |
| `m7/block_update.stone.bin` | placed stone resynced by the handler |
| `m7/section_blocks_update.door.bin` | both door halves in one section update |
| `m7/section_blocks_update.fill.bin` | RCON fill: nine changes |
| `m7/sound.place_stone.bin` | place sound at the clicked block's centre (S1) |
| `m7/swing_animation.bin` | observer sees the placer swing |
| `m7/open_sign_editor.bin` | front editor of a placed sign |
| `m7/block_entity_data.sign.bin` | sign text after sign_update |
| `m7/system_chat.build_too_high.bin` | build.tooHigh overlay, sent twice (S2) |
| `m7/level_event.break_stone.bin` | 2001 break event for observers |
| `m7/level_event.destroy_progress.bin` | 2019 every tick while digging |
| `m7/block_destruction.clear.bin` | crack cleared (255) after ABORT |
| `m7/block_event.chest_open.bin` | chest lid, one opener |
| `m7/open_screen.chest.bin` | chest menu (generic_9x3) |
| `m7/open_screen.furnace.bin` | furnace opened while the chest was open (S4) |
| `m7/container_close.bin` | server closes a removed chest's menu |
| `m7/container_set_data.furnace.bin` | furnace data slot 0 |
| `m7/container_set_content.join.bin` | empty window 0 on join, state id 1 |
| `m7/container_set_content.chest.bin` | chest contents with a stack |
| `m7/container_set_slot.offhand.bin` | off-hand slot after a full send (S4) |
| `m7/set_cursor_item.bin` | cursor resync after a wrong carried hash |
| `m7/set_player_inventory.bin` | crafting grid returned on close |
| `m7/set_equipment.sword_damage.bin` | held sword with damage 7 |
| `m7/add_entity.item.bin` | item entity thrown by Q (S5) |
| `m7/set_entity_data.item.bin` | item entity stack (index 8) |
| `m7/set_entity_motion.bin` | thrown item slowing down |
| `m7/take_item_entity.bin` | pickup of the thrown item |
| `m7/remove_entities.item.bin` | picked-up item removed |
| `m7/entity_event.swap_hands.bin` | event 55 for a hand swap |
| `m7/recipe_book_settings.bin` | fresh player's book settings |
| `m7/recipe_book_add.join.bin` | join: replace with no entries |
| `m7/recipe_book_add.crafting_table.bin` | first-tick crafting_table unlock (S7) |
| `m7/recipe_book_add.stick.bin` | stick unlocked by /recipe give |
| `m7/recipe_book_remove.bin` | stick removed by /recipe take |
| `m7/place_ghost_recipe.stick.bin` | ghost of the stick recipe |
| `m7/update_recipes.bin` | property sets and stonecutter recipes on join |
| `m7/light_update.neighbour.bin` | the same edit's light in chunk (5,-1) |
| `m7/container_set_slot.damage.bin` | a sword with damage 5 |
| `m7/container_set_slot.repair_cost.bin` | a sword with repair_cost 3 |
| `m7/container_set_slot.enchantments.bin` | a sword with sharpness 3 and unbreaking 1 |
| `m7/container_set_slot.custom_name.bin` | stone named "Blade" (plain string text) |
| `m7/container_set_slot.custom_name_styled.bin` | stone named "Red" (red, bold: a text compound) |
| `m7/container_set_slot.lore.bin` | stone with two lore lines |
| `m7/container_set_slot.unbreakable.bin` | a sword with unbreakable (unit) |
| `m7/container_set_slot.max_stack_size.bin` | stone with max_stack_size 16 |
| `m7/container_set_slot.rarity.bin` | stone with rarity epic |
| `m7/container_set_slot.dyed_color.bin` | a leather helmet dyed 16711680 |
| `m7/container_set_slot.custom_data.bin` | stone with custom_data {a:1b, b:"x", c:[1,2]} |
| `m7/container_set_slot.removed_food.bin` | an apple with food removed (!food) |
| `m7/container_set_slot.enchantment_glint_override.bin` | stone with enchantment_glint_override true |
| `m7/container_set_slot.potion_contents.bin` | a swiftness potion (W2-E type) |
| `m7/container_set_slot.attribute_modifiers.bin` | stone with one attack_damage modifier (W2-E type) |
| `m7/container_set_slot.written_book_content.bin` | a written book with one page (W2-E type) |
| `m7/container_set_slot.tool.bin` | a stick with a tool component (W2-E type) |
| `m7/container_set_slot.fireworks.bin` | a firework rocket with one star explosion (W2-E type) |

### Debug, tick and hash-order fixtures (`m9/`)

The `.bin` files are clientbound play packet bodies exactly as Paper 26.3-256 sent them, without
the packet id or length prefix, copied from the staging folder written by `plank-testkit`
`tests/paper_m9.rs` (`capture_m9_ticks`; the manifest `source` is the staged
`m9/ticks/<step>/<player>.<index>.<packet>.bin`). Every one must decode into its Plank packet
struct and re-encode to the same bytes (`crates/plank-protocol/tests/packet_golden.rs`, the
`m9_*` tests). The spike answers are in `reference/m9-research/spikes.md`.

| Fixture | Why |
|---|---|
| `m9/debug_event.neighbor_update.click.bin` | first `neighbor_updates` event of a traced lever click: subscription 14, position (1, -60, -3) |
| `m10/x1/` | `plank-testkit` `tests/paper_m10_entities.rs` (M10 spikes S1, S2, S6): a throwaway flat Paper 26.3-258-main@9ee1fac (offline, view and simulation distance 4, `spawn-protection=0`, no structures, no mobs, default Paper configuration) started through `plank_testkit::tick_cases`, frozen before the players joined; entities summoned and TNT primed between ticks, then frozen steps; every staged body is `<packet>.<test>.<n>.<player>.bin` in `target/fixture-staging/m10/x1/<test>/` |
| `m9/debug_event.neighbor_update.tick.bin` | first event of a stepped repeater tick: position (4, -60, 12) |
| `m9/ticking_state.frozen.bin` | join while frozen: tick rate 20, frozen |
| `m9/ticking_step.join.bin` | join while frozen: 0 steps to run |
| `m9/ticking_step.step.bin` | `tick step 1`: the delimiter of every harness step |
| `m9/block_event.note_block.bin` | note block clicked while frozen: block event 0/0 at the first step |
| `m9/sound.note_block.bin` | its sound (before the block event): basedrum, record source, volume 3, note 1 |
| `m9/java_hash_cases.txt` | the JDK's `HashSet`/`HashMap` iteration orders of block positions (format in its header): 656 seven-position wire sets at chosen, swept and random positions (negative ones included) and 154 map cases with puts, removals, repeated puts, the bucket-of-9 doubling under 64, the load-factor doubling at 13 keys and one treeified bucket (marked `tree`); `plank_game::util::java_hash` is tested against it |

### Climate cases (`m9b/`)

Printed by Plank's own `xtask/probe/ClimateCases.java`, which calls the official 26.3 server jar
(only its output is committed, ADR 0013); `cargo xtask extract-data` stages it and `xtask`'s
`climate_cases_parse` test checks its shape.

| Fixture | Why |
|---|---|
| `m9b/climate_cases.txt` | the climate numbers Plank's `environment` port must reproduce bit for bit (format in its header; floats as IEEE 754 bits): 80 samples of the temperature noise (seed 1234), 84 of the biome-info noise (2345) and 80 of the frozen-temperature stack (3456) with its three layers; height-adjusted temperatures and precipitation of plains, windswept hills, taiga, snowy plains, frozen and deep frozen ocean and desert in 8 columns at 10 heights for sea levels 63 and -63; the frozen modifier on a 64 × 64 grid near the origin and a 32 × 32 grid near (1000000, -2000000); `BiomeManager.getBiome`'s chosen quart cell on 24 × 24 grids at two heights for world seeds 0, 8008135 and -4172144997902289642 (with their hashed seeds) |

### Particle fixtures (`m9b/`)

The `.bin` files are `level_particles` bodies exactly as Paper 26.3-257 sent them, without the
packet id or length prefix, copied from the staging folder written by `plank-testkit`
`tests/paper_m9b_world.rs` (`s5_eyeblossom`; the manifest `source` is the staged
`m9b-world/eyeblossom/level_particles.<open|close>.<n>.bin`). Each must decode into
`LevelParticles` and re-encode to the same bytes (`crates/plank-protocol/tests/packet_golden.rs`,
`m9b_level_particles_eyeblossom`). The spike answers are in `reference/m9-research/spikes-m9b.md`.

| Fixture | Why |
|---|---|
| `m9b/level_particles.eyeblossom_open.bin` | a closed eyeblossom at (4, -59, 2) opening on a random tick at time 12600: one `minecraft:trail` particle at the block centre, colour 0xfc7812, duration 21, no spread or speed, count 1 |
| `m9b/level_particles.eyeblossom_close.bin` | an open eyeblossom at (4, -60, 7) closing on a random tick at time 23500: colour 0x5f5f5f, duration 22 |

### Combat packets (`m10/x3/`)

The `.bin` files are play bodies exactly as Paper 26.3-258 sent them, without the packet id or
length prefix, copied from the staging folder written by `plank-testkit`
`tests/paper_m10_combat.rs` (the manifest `source` is the staged `m10-x3/bodies/<file>`). The
name starts with the packet (`<packet>.<case>.bin`), so the M10 golden walker of
`crates/plank-protocol/tests/packet_golden.rs` (`m10_every_captured_body_round_trips`) decodes
and re-encodes each one. Entity ids: Attacker 1, Victim 2, the armor stand 4. The spike answers
are in `reference/m10-research/spikes-m10-x3.md`.

| Fixture | Why |
|---|---|
| `m10/x3/damage_event.explosion_position.bin` | S21: `/damage Victim 2 minecraft:explosion at 3.5 -60 3.5`: no entity, the source position (3.5, -60, 3.5) |
| `m10/x3/damage_event.generic.bin` | S21: `/damage Victim 10` (generic, no entity, no position) |
| `m10/x3/damage_event.generic_kill.bin` | S21: `/kill Victim` through a totem of undying (generic_kill, no entity) |
| `m10/x3/damage_event.mob_attack.bin` | S21: `/damage Victim 10 minecraft:mob_attack by <armor stand>` at difficulty normal: cause and direct entity the armor stand (4) |
| `m10/x3/damage_event.player_attack.bin` | S16: what the victim received for a full-strength diamond-sword hit: victim 2, damage type player_attack, cause and direct entity the attacker (1), no position |
| `m10/x3/entity_event.death.bin` | S21: event 3 (death) of the victim (2), as an observer received it after `/kill` |
| `m10/x3/entity_event.totem.bin` | S21: event 35 (totem of undying used) of the victim (2), as an observer received it after lethal `/damage` with a totem in the off hand |
| `m10/x3/hurt_animation.player_attack.bin` | S16: the victim's own hurt tilt for the hit from the attacker two blocks west of it, yaw 89.99999 (Paper sends none for sources without an entity) |
| `m10/x3/level_particles.damage_indicator.bin` | S16: the damage indicators of a 7-point hit: at (2.5, -59.1, 0.5), spread (0.1, 0, 0.1), speed 0.2, count 3 |
| `m10/x3/level_particles.sweep_attack.bin` | S16: the sweep particle of a hit facing +x: at (1.5, -59.1, 0.5), offsets (1, 0, 0), count 0 |
| `m10/x3/set_entity_motion.knockback.bin` | S16: the victim's own motion after a full-strength hit from the west (0.4, 0.3608, 0) in low-precision form |
| `m10/x3/set_entity_motion.sprint_knockback.bin` | S16: the same with sprint knockback (0.7, 0.4, 0) |
| `m10/x3/set_health.player_attack.bin` | S16: the victim's health after the 7-point hit: 13, food 20, saturation 5 |
| `m10/x3/update_attributes.armor_chest.bin` | S19: after a diamond chestplate was equipped: armor and armor_toughness with minecraft:armor.chestplate 8 and 2 |
| `m10/x3/update_attributes.creative.bin` | S19: after `gamemode creative`: block_interaction_range with minecraft:creative_mode_block_range 0.5 and entity_interaction_range with minecraft:creative_mode_entity_range 2 |
| `m10/x3/update_attributes.multi.bin` | S19: a stick whose attribute_modifiers touch six syncable attributes selected: six snapshots in Paper's hash order (max_health, armor, gravity, scale, attack_speed, movement_speed in this run) |
| `m10/x3/update_attributes.paper_max_health.bin` | S19: Paper's lone max_health snapshot (base 24 = the current maximum, no modifiers) sent to the player with its set_health when the maximum changed |
| `m10/x3/update_attributes.sprint_start.bin` | S16: sprinting started: movement_speed base 0.1 with minecraft:sprinting 0.3 (add_multiplied_total) |
| `m10/x3/update_attributes.sprint_stop.bin` | S16: the sprint stopped by a sprint-knockback hit that also changed the sword's durability: attack_speed (modifier re-added) and movement_speed without modifiers |
| `m10/x3/update_attributes.sword_hotbar.bin` | S19: the player's own snapshot after selecting a diamond sword: attack_speed base 4 with minecraft:base_attack_speed -2.4 (add_value) |
### M10 entity packet fixtures (`m10/x1/`)

The `.bin` files are bodies exactly as Paper 26.3-258 sent them, without the packet id or length
prefix, copied from the staging folder written by `plank-testkit` `tests/paper_m10_entities.rs`
(the manifest `source` is the staged file, `m10/x1/<test>/<packet>.<test>.<n>.<player>.bin`).
Each must decode into its packet and re-encode to the same bytes
(`crates/plank-protocol/tests/packet_golden.rs`, `m10_every_captured_body_round_trips`, which
takes the packet from the file name before the first dot). The spike answers are in
`reference/m10-research/spikes-m10-x1.md`.

| Fixture | Why |
|---|---|
| `m10/x1/add_entity.falling_sand.bin` | falling sand summoned at (2.5, -59, 9.5) (S1): type falling_block, data 121 (the sand state), zero motion |
| `m10/x1/add_entity.primed_tnt.bin` | TNT primed by a lever at (20, -60, 0) (S2): type tnt, data 0, the random launch motion (0.0145, 0.2, 0.0137) |
| `m10/x1/add_transient_block.sand_landing.bin` | falling sand landing at (2, -60, 9) (S1): the sand state, sent between the landing's block_update and the entity's removal |
| `m10/x1/entity_event.op_level_0.bin` | `deop Bravo` (S1): Bravo's own entity, event 24 (permission level 0) |
| `m10/x1/entity_event.op_level_4.bin` | `op Bravo` (S1): Bravo's own entity, event 28 (permission level 4) |
| `m10/x1/explode.tnt_in_water.bin` | a TNT exploding in water at (12.5, -62.33, -47.5) (S2): radius 4, 0 blocks, knockback present and zero, explosion_emitter, the default block particles |
| `m10/x1/explode.tnt_player_3_blocks.bin` | a lever-primed TNT at (20.647, -59.939, 0.639) seen by a creative player 3 blocks east (S2): radius 4, 95 blocks, knockback (0.5636, 0.3080, -0.0275) |
| `m10/x1/explode.tnt_player_61_blocks.bin` | the same explosion seen by a player 61 blocks away (S2): no knockback |
| `m10/x1/explode.tnt_player_6_blocks.bin` | the same explosion seen by a creative player 6 blocks west (S2): knockback (-0.2242, 0.0569, -0.0051) |
| `m10/x1/remove_entities.sand_landing.bin` | the landed falling sand's removal (S1): one id |
| `m10/x1/set_entity_data.item_stack.bin` | an item entity's stack in its spawn bundle (S1): index 8, 1 cobblestone |
| `m10/x1/set_entity_motion.falling_sand.bin` | falling sand's first tracker motion (S1): (0, -0.0392, 0) |
| `m10/x1/set_experience.orb_total_1.bin` | a survival player taking an orb of 1 from 0 (S6): level 0, progress 1/7, total 1 |
| `m10/x1/set_experience.orb_total_7_level_1.bin` | the seventh orb of 1 (S6): level 1, progress 0, total 7 |
| `m10/x1/take_item_entity.item_pickup.bin` | Alpha picking up a 1-stone item whose pickup delay ran out (S1): item, collector, count 1 |
| `m10/x1/teleport_entity.item_tp.bin` | `tp` of an item to (3.5, -60, 3.5) (S1): zero delta and rotation, no relative flags, on ground |
### Living packets (`m10/x2/`)

The `.bin` files are clientbound play packet bodies exactly as Paper 26.3-258 sent them, without
the packet id or length prefix, from `plank-testkit` `tests/paper_m10_living.rs` (the manifest
`source` is the staged `m10-x2/bodies/<file>`). Each must decode into its Plank packet struct and
re-encode to the same bytes (`crates/plank-protocol/tests/packet_golden.rs`,
`m10_every_captured_body_round_trips`). The spike answers are in
`reference/m10-research/spikes-m10-x2.md`.

| Fixture | Why |
|---|---|
| `m10/x2/cooldown.ender_pearl.bin` | S15: an ender pearl thrown: group `minecraft:ender_pearl`, 20 ticks |
| `m10/x2/damage_event.fall.bin` | S11: a 25-block fall: the player, damage type `fall`, no entity, no position |
| `m10/x2/entity_event.death_smoke.bin` | S11: entity event 60 for the dead player, 20 ticks after its death |
| `m10/x2/player_combat_kill.fell_ladder.bin` | S11: a fall off a ladder: `death.fell.accident.ladder` with the player's name component |
| `m10/x2/player_combat_kill.hidden.bin` | S11: `show_death_messages false`: an empty text |
| `m10/x2/remove_mob_effect.absorption.bin` | S14: absorption removed when its amount reached 0 |
| `m10/x2/respawn.after_death.bin` | S9: the respawn after a death: overworld, survival, the last death location, nothing kept |
| `m10/x2/set_experience.respawn_kept.bin` | S11: the experience bar of a respawn with `keep_inventory` |
| `m10/x2/update_mob_effect.hidden_chain_downgrade.bin` | S14: strength II expired over a hidden strength I: amplifier 0, 699 ticks, no blend flag |
| `m10/x2/update_mob_effect.speed_ii.bin` | S14: `/effect give speed 30 1`: amplifier 1, 600 ticks, visible, icon and blend |

### Projectile fixtures (`m10b/x1/`)

Trajectories and packet bodies from `plank-testkit` `tests/paper_m10b_projectiles.rs` (the
manifest `source` is the staged file under `m10b/x1/<test>/`). A trajectory is text: `#`
comment lines (Paper build, the summon, the columns), then one row per frozen step `tick x y z vx
vy vz ground` with Rust's shortest exact form of each double (tick 0 is the summoned state; ground
is `inGround` for arrows and tridents, `OnGround` otherwise); rows are cut after the landing.
Replay tests feed tick 0 into the domain `tick` and compare every later row exactly. The spike
answers are in `reference/m10-research/spikes-m10b-x1.md`.

| Fixture | Why |
|---|---|
| `m10b/x1/trajectory.arrow.txt` | S1: arrow, motion (1, 0.5, 0): move by the old motion, then drag 0.99f, then gravity 0.05; lands at tick 28 with the 0.05 back-off |
| `m10b/x1/trajectory.trident.txt` | S1: trident, same motion: identical to the arrow in air |
| `m10b/x1/trajectory.arrow_water.txt` | S1: arrow inside water, motion (1, 0, 0): water drag 0.6f from the second tick |
| `m10b/x1/trajectory.snowball.txt` | S1: snowball, motion (1, 0.5, 0): gravity 0.03, drag 0.99f, then the move by the new motion (egg and ender pearl identical) |
| `m10b/x1/trajectory.snowball_water.txt` | S1: snowball inside water, motion (1, 0, 0): water drag 0.8f from the second tick |
| `m10b/x1/trajectory.experience_bottle.txt` | S1: experience bottle, motion (1, 0.5, 0): gravity 0.07 |
| `m10b/x1/trajectory.splash_potion.txt` | S1: water splash potion, motion (1, 0.5, 0): gravity 0.05 (lingering identical) |
| `m10b/x1/trajectory.small_fireball.txt` | S1: small fireball, motion (0.1, 0, 0), `acceleration_power` 0.05: plus the unit motion times the power, times 0.95f, then the move |
| `m10b/x1/trajectory.wind_charge.txt` | S1: summoned wind charge, motion (0.5, 0, 0): acceleration 0.1 (summoned default), inertia 1 |
| `m10b/x1/trajectory.firework.txt` | S1: firework rocket, motion (0.05, 0.1, 0), `LifeTime` 30: x and z times 1.15, y plus 0.04, then the move |
| `m10b/x1/add_entity.snowball_thrown.bin` | S12: a snowball thrown by a survival player (id 1): data 1 (the owner), spawned at the eye minus 0.1 |
| `m10b/x1/cooldown.ender_pearl_0.bin` | S12: the ender pearl cooldown ended (duration 0), 20 player ticks after the throw |
| `m10b/x1/cooldown.wind_charge_10.bin` | S12: a wind charge thrown: group `minecraft:wind_charge`, 10 ticks |
| `m10b/x1/projectile_power.wind_charge.bin` | S7: a summoned wind charge's acceleration power 0.1 |
| `m10b/x1/sound_entity.trident_throw.bin` | S14: `item.trident.throw`, player source, on the thrown trident |
| `m10b/x1/damage_event.trident.bin` | S14: a thrown trident hitting a player: type trident, cause the thrower, direct the trident |
| `m10b/x1/game_event.arrow_hit_player.bin` | S4: game event 6 to the owner of an arrow that hurt another player |

### Shield and mace packets (`m10b/x2/`)

Play bodies from Paper 26.3-259 staged by `tests/paper_m10b_combat.rs` (answers in
`spikes-m10b-x2.md`).

| Fixture | Why |
|---|---|
| `m10b/x2/cooldown.shield_disabled.bin` | CB S5: an axe disabled the victim's shield: minecraft:shield, 100 ticks |
| `m10b/x2/level_event.mace_smash.bin` | CB S11: mace smash: event 2013 at (2, -61, 0), data 750 |

### Mob packet sequences (`m11a/x0/`)

Text renderings of the X0 spike's captures against Paper (packet kinds and the fields the
suites compare; attribute order is a hash order, compared as a set).

| File | What |
|---|---|
| `m11a/x0/spawn.txt` | The pairing of summoned mobs: `add_entity`, data, attributes and equipment, then the first update behind a position sync |
| `m11a/x0/hit_death.txt` | A killing hit on a zombie: damage event, death sound, orbs before items, entity event 3, and event 60 with the removal 20 ticks later |
| `m11a/x0/breeding.txt` | Two cows fed and breeding: love hearts, the orb before the baby, the baby's first attributes |
| `m11a/x0/ear_ranges.txt` | Entity activation range: which probes (chickens, endermites, babies) are active or inactive around a player |

### Worldgen template block entities (`worldgen/`)

| File | Source | Why |
|---|---|---|
| `worldgen/template_block_entities.txt` | `probe/template_block_entities.txt` | Per-kind block-entity counts and hashes over the official 26.3 server's built-in templates (as its structure probe printed them); the template tests compare Plank's load-and-save of every kind against it |

### Worlds (`worlds/`)

`worlds/flat/` is a small copy of the reference world (open it through a copy):

| Fixture | Source | Why |
|---|---|---|
| `worlds/flat/level.dat` | `reference/level.dat` | DataVersion 5023, `version` 19133, Paper brand |
| `worlds/flat/level.dat_old` | `reference/level.dat_old` | the previous `level.dat`, for the `_old` fallback and rotation |
| `worlds/flat/data/minecraft/world_clocks.dat` | `reference/data/minecraft/world_clocks.dat` | stale root copy Paper no longer reads once the overworld has Paper data; must stay byte-identical |
| `worlds/flat/dimensions/minecraft/overworld/data/minecraft/world_gen_settings.dat` | same path in `reference/` | seed 1234567890, classic flat generator, `structure_overrides` [strongholds, villages] |
| `worlds/flat/dimensions/minecraft/overworld/data/minecraft/world_clocks.dat` | same path in `reference/` | the per-dimension clocks Paper reads and writes |
| `worlds/flat/dimensions/minecraft/overworld/data/minecraft/game_rules.dat` | same path in `reference/` | game rules (`advance_time`); must stay byte-identical |
| `worlds/flat/dimensions/minecraft/overworld/data/minecraft/weather.dat` | same path in `reference/` | weather; must stay byte-identical |
| `worlds/flat/dimensions/minecraft/overworld/data/paper/metadata.dat` | same path in `reference/` | the world UUID |
| `worlds/flat/dimensions/minecraft/overworld/data/paper/level_overrides.dat` | same path in `reference/` | spawn, game time, difficulty settings |
| `worlds/flat/dimensions/minecraft/overworld/region/r.0.0.mca` | repacked from `reference/…/overworld/region/r.0.0.mca` | FULL (0,0), (1,0), (0,1) and the protos (13,0) `initialize_light`, (15,0) `biomes`, (16,0) `structure_starts`; original timestamps; padded |
| `worlds/flat/dimensions/minecraft/overworld/region/r.0.-1.mca` | repacked from `reference/…/overworld/region/r.0.-1.mca` | the edited FULL chunk (0,-2) |
| `worlds/flat/dimensions/minecraft/overworld/entities/r.0.0.mca` | repacked from `reference/…/overworld/entities/r.0.0.mca` | one entity chunk (0,0) (a zombie horse and an item) that Plank must never touch |
| `worlds/flat/players/data/201f0b0e-bde0-323f-9155-8fbd93ba7e75.dat` | same path in `reference/` | `DiffJoin` (offline UUID): a live player with exactly 49 top-level keys, at (7.5, -60, -6.5) |
| `worlds/flat/players/data/201f0b0e-bde0-323f-9155-8fbd93ba7e75.dat_old` | same path in `reference/` | DiffJoin's previous save |
| `worlds/flat/players/data/05c509a1-4bd3-3c50-be6a-1186f5ad3ddf.dat` | same path in `reference/` | `Bot04` (offline UUID): a dead player (`Health` 0) with 52 top-level keys |

`worlds/terrain/` holds only the level files of S, so opening it imports nothing and every chunk
is missing (a noise world: Plank serves those chunks empty and never saves them):

| Fixture | Source | Why |
|---|---|---|
| `worlds/terrain/level.dat` | `S/level.dat` | level.dat of S |
| `worlds/terrain/dimensions/minecraft/overworld/data/minecraft/world_gen_settings.dat` | same path in `S/` | noise generator (`minecraft:overworld` settings), seed 1234567890 |
| `worlds/terrain/dimensions/minecraft/overworld/data/minecraft/world_clocks.dat` | same path in `S/` | world clocks of S |
| `worlds/terrain/dimensions/minecraft/overworld/data/paper/metadata.dat` | same path in `S/` | the world UUID; with `level_overrides` and `world_gen_settings` the world has the Paper layout |
| `worlds/terrain/dimensions/minecraft/overworld/data/paper/level_overrides.dat` | same path in `S/` | spawn, game time, difficulty of S |

## `MANIFEST.json` (schema 1, frozen)

```json
{ "schema": 1, "paper_build": "26.3-251-da964e3", "created": "YYYY-MM-DD",
  "files": [{"path": "chunks/flat.full.0.0", "bytes": 616, "sha256": "<64 hex>",
             "kind": "record|region|nbt-gzip|nbt-raw|lz4block|json|text|packet",
             "source": "<staging path>#<x,z>", "note": "<the SELECTION reason>"}] }
```

The `packet` kind (a raw packet body, `.bin`) was added for the M4 captures; the schema number is
unchanged because older manifests stay valid.

`MANIFEST.json`, `SELECTION.json` and this README are the only files not listed in the manifest.
