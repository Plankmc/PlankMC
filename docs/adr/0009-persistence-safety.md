# ADR 0009: Persistence safety

- Status: Accepted (2026-11-15)

## Context

Plank reads worlds written by Paper 26.3 (and vanilla 26.3) and writes worlds Paper must open
again. Plank models only part of what a world holds: no entities, no ticks, no structures, no
light engine, no datafixer. Vanilla, when it cannot read a chunk, logs an error and regenerates
over it; Paper does the same. For Plank that would turn every gap in its model into silent data
loss. The rule that drives every decision below: **Plank never overwrites what it could not read,
and never drops what it read but does not understand.**

## Decision

### The DataVersion gate (D9)

Every object (`level.dat`, chunk, player file, SavedData file) is gated on its own `DataVersion`.
Plank has no datafixer, so it accepts exactly the versions that need none. The versions below are
those of 26.3; a 26.4 world accepts only 5136 for `level.dat`, chunks and players.

| Object | Accepted | When refused |
|---|---|---|
| `level.dat` | `DataVersion` 5016–5023, `version` 19132 or 19133, `Version.Series` `main` if present | the server refuses to start: "Open the world once in Paper 26.3 and stop it cleanly to upgrade it" |
| Chunk | 5016–5023 | kept on disk untouched, served in memory as `Volatile` (see below), error log |
| Player file | 5016–5023 | the player joins at spawn and the file is never written that session, warning on every join |
| SavedData | from the version at which its form became today's (below) up to the running one | the server refuses to start, names the file and writes nothing |
| SavedData without a `DataVersion` | — | `world_gen_settings`: the server refuses to start; any other file is ignored that session and never rewritten |

The floor is one function, `plank_anvil::gate::floor`. Paper and vanilla rewrite SavedData only
when its content changes, so a world keeps files at the version that last wrote them, also files
older than the running game. A refused file must not stand in for defaults (a lost `/gamerule` or
world border is data loss), so each kind has its own floor, read from the data fixers:

| Saved data | Oldest `DataVersion` read | Last fix that rewrites it |
|---|---|---|
| `command_storage`, `stopwatches` | any | none |
| `maps/last_id` | 1925 | map id format |
| `random_sequences` | 3565 | sequence settings |
| `maps/<id>` | 2537 | dimension names |
| `chunk_tickets`, `raids` | 4309 | ticket positions, raid keys |
| `scoreboard` | 4541 | `chain` renamed in criteria |
| `world_border` | 4657 | warning time |
| `world_gen_settings`, `game_rules`, `world_clocks`, `weather`, `ender_dragon_fight`, `custom_boss_events`, `paper/*` | 4772 | the conversion to the 26.x layout, which creates them |

A map changed again only in its frames and banners, so its content decides: one holding a frame
or a banner saved before 3813 (their keys), or a banner name saved before 4292 (the text form), is
refused; a map without them, which nothing rewrites once it is locked, is read.

The one other part of these files that later versions changed is an item shown by the hover event of a
text (scoreboard, boss bar and map names): a file older than 26.3 whose hover item is stored in
another form than 26.3's is refused like an older file (before 4772, any hover item with
components counts as one). In 26.4 mode such an item gets the sounds
26.4 requires when it is read. A missing or newer `DataVersion` is never accepted, and Plank never
re-stamps data it did not parse.

### Never-overwrite, in two layers

1. **The application** marks such chunks `Volatile`. A `Volatile` chunk is served (generated in
   memory for a flat world, empty otherwise) and never handed to `save_chunk`. Reasons:
   `Refused` (including a chunk whose upgrade is not finished, below), `Corrupt` (including unreadable), `NotReproducible` (no generator can rebuild the
   world's terrain), `SaveRefused`, `SaveTooLarge`, `SaveFailed`.

   The last three are not terrain shown in place of a stored chunk: they are the stored chunk with
   newer edits whose own save failed. Its entities are still saved, in their own record, so one
   that walks out is not stored twice and one that walks in is not lost. After a
   refusal the price is that a restart brings the older blocks back around them. After the other
   two no older copy is left in use: the adapter moves it to the world's `set_aside` folder, and
   the chunk is tried once more when it unloads or the server stops; a refused one never is.
2. **The adapter** keeps its own refusal sets per worker (`refused`, `not_full`,
   `replace_granted`) and honours `SaveIntent`, so even an application bug cannot overwrite a
   refused, corrupt or proto slot:
   - `Update`: the normal save of a FULL chunk Plank loaded or generated.
   - `CreateIfAbsent`: pregeneration; written only into an empty, unprotected slot.
   - `ReplaceProto`: a flat chunk replacing a non-FULL (proto) slot, carrying the proto's
     structure data (below).

   The POI record of a refused, corrupt or pending chunk is never written either: the terrain
   shown in its place has other points of interest. The application sends no POI save or
   invalidation for a `Volatile` chunk, and the adapter drops one that comes anyway.

   The entities of such a chunk are not loaded, even when their own record is readable: in the
   terrain shown instead they could walk into the next chunk and be stored twice. The record
   keeps its bytes. An entity save that was made while the chunk was still in use is written.

   Intents merge upward when saves coalesce, so a later `Update` of a chunk that replaced a proto
   is still allowed.

Plank writes FULL chunks (rule R25: compatibility with Paper worlds, import and export, comes
first), with the one vanilla-like exception below. A non-FULL slot it did not write is written
only by `ReplaceProto`. What this means for the
generation creature pass (vanilla's `SPAWN` status, M11b):

- **Reading.** A chunk vanilla or Paper stored at `light` or `spawn` is complete terrain and loads
  as a full chunk; a `light` one still owes its creature pass, which Plank runs once the chunk and
  its neighbours are ready, and the entities its proto root kept join its entity slot. Plank then
  stores it FULL.
- **Pregeneration** runs the pass itself, as Paper does under Chunky: each region is generated
  with a one-chunk margin that is kept in memory and never written, lit, given its creature
  pass with the runtime pass's seeding, and written FULL with its mobs in the entity record.
- **A runtime chunk saved before its pass** (its neighbours never loaded, as at the edge of the
  loaded area) is the exception to R25 and follows vanilla: it is written at its real status,
  `light` (complete terrain and light, `SPAWN` next), so Plank, Paper or vanilla runs the pass
  when it next loads the chunk. Pregenerated chunks and chunks whose pass ran stay FULL.

### Region header entries

- Entries that cannot point at data (`sector < 2`, start beyond the end of the file) are cleared
  as vanilla does; nothing can be lost there.
- Entries with a sector count of 0 that point inside the file are **protected**: their sectors
  stay reserved, the entry stays in the header, the slot reads as corrupt and is never written.
  Vanilla drops them in memory and its next header write loses data Paper's recovery could still
  read.
- Entries that overlap another entry or run past the end of the file are **protected** for
  their whole claimed range, so a growing file never allocates into them (switch
  `region::DETECT_OVERLAPS`). Vanilla does not detect them, and first-fit allocation could free a
  neighbour's sectors.
- There is no Moonrise-style header recalculation.

### I/O errors are not absence

Only a missing file (or a zero header entry) means "absent". Any other I/O error (permissions, a
Windows sharing violation, `EIO`, a directory where a file should be) makes the object
**unreadable**, and Plank treats it like corrupt data: never overwritten that session, never
backed up, never "restored". For `level.dat` and `world_gen_settings` that refuses the start;
for a player file it refuses the join with "Your player data could not be read; please try again
later."; for a chunk it marks the chunk `Volatile`. A record whose NBT root parsed completely is
still read when the compression trailer after it is damaged (vanilla never reads the trailer).

### Carry-through and proto carry (D5)

- Every chunk root key Plank does not own is kept verbatim and in order: block and fluid ticks
  (with their `t`), `structures`, `PostProcessing`, `UpgradeData`, `blending_data`,
  `below_zero_retrogen`, `ChunkBukkitValues` and unknown keys. Unknown section keys are kept
  per section. Block entities keep their whole compound, unknown ids included. `InhabitedTime`
  stays as loaded.
- Biome names Plank does not know (a biome datapack such as Terralith on the Paper side) are
  carried, not marked unsaveable: refusing every save of such chunks would lose the player's
  block edits instead. The section's biome container is kept as read (a carried section entry
  under the codec's own `biomes` key) and the cells load as plains, which is also what the
  client is sent, since its registry only has the synced ids. A save writes the raw container
  back verbatim while no biome cell changed; after a biome edit, cells that were unknown and
  still hold plains keep their raw name and every other cell takes its new biome's name. A
  chunk written this way reads back the same in Paper with the datapack. (Unknown *block*
  names still load as air, as in vanilla: no datapack can add blocks.)
- For a non-FULL chunk the codec returns only its status, `InhabitedTime` and its `structures`
  and `ChunkBukkitValues`. A flat replacement adopts them (as vanilla's proto-to-level promotion
  does), so structure starts that neighbouring protos look up through their `References` survive.
  Everything else in a proto belongs to terrain Plank replaces.
- The exception is a proto with a `below_zero_retrogen` key, readable or not. When vanilla or
  Paper upgrades a finished 1.17 overworld chunk, it sets the status back to `empty`, keeps the
  blocks, block entities and everything else that was built, and leaves this key so that the next
  load adds the terrain below zero. A world upgraded ahead of time (`--forceUpgrade`) is full of
  such chunks. Plank does not run that step and the blocks are not its own to replace, so the
  codec returns `PendingUpgrade`: the chunk, its POI record and its entity record are never
  written, none of the three is used, generated terrain is served from memory, and one error line
  names the chunk. Loading the chunk once with vanilla or Paper 26.3 finishes the upgrade. A
  `light` or `spawn` chunk with the key already has its terrain and loads as a full chunk; a
  `light` one takes no creature pass when vanilla would skip it (the key is readable and its
  target status comes after `light`).
- The same holds for a proto at `terrain`, `features` or `initialize_light` with an `UpgradeData`
  key, readable or not. The upgrade of a chunk from before 1.13 whose light was not finished
  gives it such a status over the blocks players built (the old `carvers` is `terrain` today). In
  the overworld it also gets the retrogen key; in the nether and the end `UpgradeData` is the
  only sign, and no chunk generated since 1.13 has it.
- Player files and `level.dat` are merged: Plank rewrites only the keys it owns and preserves
  everything else; a player's vehicle position follows the player.

### Heightmaps

Saved heightmaps of the right length are kept verbatim; wrong-length or missing ones are primed
with vanilla's algorithm. `Chunk::set_block` updates every stored final heightmap exactly as
vanilla's `Heightmap.update`; bulk edits through `section_mut` mark the heightmaps stale and the
encoder writes freshly primed values. Paper trusts saved FULL heightmaps forever, so Plank never
saves stale ones.

### Light (D6, concern C4)

- Light is **trusted** only under Paper's rule: the chunk is FULL, `isLightOn` is present and
  `starlight.light_version` is 10. Trusted light is kept verbatim per section state (`Null`,
  `Uninit`, `Init`, `Hidden`) and written back unchanged with `isLightOn:0b` and
  `starlight.light_version:10`.
- Untrusted chunks (saved by vanilla, malformed Starlight data) and generated chunks get Plank's
  simple light until the light engine (M8).
- Any edit makes the light `Computed`. Computed light is written as plain `BlockLight`/`SkyLight`
  arrays for initialised sections only, **without** `isLightOn` or Starlight keys, so Paper and
  vanilla relight the chunk. Whether to write those arrays at all is one switch,
  `codec::WRITE_COMPUTED_LIGHT_ARRAYS` (C4).

### Palette order (concern C1)

Paper reuses the in-memory palette and longs on save when every entry is used and the bit width
is unchanged; most real palettes are not in first-occurrence order. Plank keeps the disk palette
order and longs on load and applies the same reuse rule on save (otherwise first-occurrence order,
vanilla's packing). Unedited sections therefore round-trip byte for byte, and pregenerated
chunks carry the order Paper sends. The rule lives only in `PalettedContainer::to_disk`.

### The session lock and its registry

`session.lock` is locked like Java does: a POSIX `fcntl` write lock on the whole file on Unix,
`File::try_lock` on Windows, with the snowman bytes written through the held handle. POSIX locks
never conflict within one process, and closing *any* descriptor of the file drops the lock, so
the lock is backed by a process-wide registry of canonical world paths that is checked **before**
the file is opened (the JDK keeps the same table). This registry
(`static REGISTRY: Mutex<BTreeSet<PathBuf>>` in `plank-anvil::session_lock`) is **the only
global mutable state in Plank**, an explicit exception to the rule in
[`architecture.md`](../architecture.md). The lock file is never reopened in-process and never
deleted; a second server on the same world refuses to start with "already locked (possibly by
other Minecraft instance?)".

### World layout and import

- Plank reads and writes the Paper 26.x layout: per-dimension SavedData under
  `dimensions/minecraft/overworld/data/`, `data/paper/{metadata, level_overrides}`. It reads the
  dimension copy first and falls back to the vanilla root `data/minecraft/` only when the Paper
  files are absent.
- A vanilla-layout world is imported at open the way Paper's `VanillaWorldMigration` would,
  but every file is created **new** (never replacing an existing file, whatever its state) and
  nothing is deleted: the root files and `uid.dat` stay in place.
- There is no dual-write of the vanilla root layout, and the nether and end folders are never
  opened for writing (overworld only, D1).
- A new world is created only in an empty folder: player, region or SavedData files without a
  `level.dat` refuse the start, because Paper skips its initial `level.dat` write and a world
  killed before its first save looks exactly like that.
- `level.dat` is replaced with vanilla's temp-file-and-`_old` rotation; SavedData is written to
  a temp file and renamed. A failed rename is retried with backoff (up to 12 attempts, about
  2.2 s), because a Windows antivirus or indexer can briefly hold a just-written file.

## Consequences

- A world Plank cannot fully read is still served, and Paper finds it unchanged afterwards.
- Operators must open older worlds once in Paper 26.3; Plank prints that instruction.
- A refused player file loses that session's progress for that player (logged on every join).
- More state in both layers, and every refusal path needs a test; the golden, storage-engine and
  persistence suites cover them (see [`testing.md`](../testing.md)).
