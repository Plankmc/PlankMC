# ADR 0008: Storage ports and IO threads

- Status: Accepted (2026-11-15)

## Context

M3 stores worlds in vanilla's Anvil format. Reading a chunk means opening a region file,
decompressing a record, parsing NBT and building a domain chunk; saving is the same in reverse.
That is milliseconds of work per chunk and unpredictable disk latency, and the game thread must
keep 20 TPS ([ADR 0004](0004-tick-drivers-and-regions.md)). Vanilla and Paper solve this with
IO workers (`IOWorker`, Moonrise's `MoonriseRegionFileIO`) that own the region files and hand
results back to the main thread.

Plank also has to keep the door open for Folia-style regions (M13), where several threads
submit storage work at once, and for pregeneration (D18), where generator threads save chunks
before the game thread exists.

## Decision

### Ports

- The driven port `WorldStorage` (`plank-ports::storage`) is `Send + Sync` and every method
  takes `&self`. Every call is a **non-blocking hand-off**, except `shutdown`. The storage is
  an `Arc` shared by the game thread and the pregeneration threads.
- Results come back through the driving port `IoCompletionSink` as `IoCompletion` values
  (`ChunkLoaded`, `ChunkSaveFailed`, `PlayerLoaded`, `PlayerSaveFailed`, `LevelSaveFailed`,
  `Flushed`). The application implements the sink by pushing `Inbound::Io` into the game loop's
  existing flume inbox, so completions are handled **between ticks, in arrival order**, like any
  other message.
- The sink holds a `flume::WeakSender`: storage threads never keep the game loop alive, and the
  loop's "channel disconnected" stop path still works when the server is dropped.
- `ChunkGenerator::persistent()` tells the application whether generated chunks may be saved
  (see [ADR 0009](0009-persistence-safety.md)).
- `plank-ports` also ships `NullStorage` (everything missing, nothing kept) and, behind the
  `testing` feature, `MemoryStorage` with the same contract, so the lifecycle is tested
  without disk.

### Threads

`plank-anvil`'s `AnvilStorage` runs plain std threads (no tokio), each spawned with an explicit
8 MiB stack because deep NBT documents are cloned and compared recursively:

- **Chunk workers** (`Plank Chunk IO #i`, `clamp(cpus/2, 1, 4)` of them). A chunk key is routed
  by a hash of its **region** coordinates, so one worker exclusively owns each `RegionFile`
  (no locks around files, and a load after a save of the same chunk is naturally ordered).
  Each worker keeps a small LRU of open regions and a negative cache of regions that do not
  exist.
- **One meta worker** (`Plank Meta IO`), strict FIFO, for `level.dat`, SavedData and player
  files. It owns the raw level documents, so the application sends only owned values
  (`LevelSave`, `PlayerSave`). FIFO order gives per-player ordering for free: a rejoin's load
  is queued after the quit's save. Players never wait behind chunk loads.
- Decompression, NBT decoding and domain building happen on the workers.

### Coalescing and read-your-writes

- Pending saves are kept per chunk in insertion order (like vanilla's `LinkedHashMap`). A newer
  save of the same chunk replaces the content but keeps the queue position; the latest content
  wins.
- `SaveIntent` (`CreateIfAbsent < Update < ReplaceProto`) merges upward: the coalesced save
  keeps the larger intent, and a `CreateIfAbsent` never replaces a pending or failed `Update`
  or `ReplaceProto`.
- A load first looks at the pending save, then at saves whose write **failed** with an I/O
  error (kept until close for a retry), and only then at the disk. A load therefore always
  observes the latest accepted save of its chunk. Permanent failures (`Encode`, `TooLarge`,
  `Refused`) are reported, not kept; after the first two the older record is moved to the world's
  `set_aside` folder, so that no load brings it back, or the save is kept while that fails.
- Workers interleave at least one write per 8 reads, so writes never starve.

### Snapshots

`Chunk` holds `Vec<Arc<Section>>` plus `Arc` light, block entities and carried data
(copy-on-write). Unloading **moves** the boxed chunk into the save; autosave **clones** it,
which costs about 30 reference-count increments, and the game keeps mutating its copy
(`Arc::make_mut` copies only the touched section).

### Guarantees

| # | Guarantee |
|---|---|
| G1 | A load after an accepted save sees that save or a newer one, including a save whose write failed with `Io` (until close). Permanent failures are reported and not kept |
| G2 | A player's rejoin sees their quit save (FIFO meta worker) |
| G3 | Level files have a single writer (the meta worker) |
| G4 | Each `RegionFile` has exactly one owner, with no locks |
| G5 | After a **process** crash at any point of a write, the slot holds the old or the new copy (allocate before free, external `.mcc` committed before the header, header after data; a chunk that stays external keeps the compression its stub names, so payload and marker change together). Power loss or a kernel crash is **not** covered: the external payload is synced before its rename, but nothing orders the header against it, the same window Paper has |
| G6 | `shutdown()` returns only when every accepted write is written or reported (after one retry), written regions are padded and fsynced, and the session lock is released |
| G7 | Data Plank refused or could not read is never overwritten ([ADR 0009](0009-persistence-safety.md)) |
| G8 | The application never relies on completion order across workers (holder states, a *doomed* flag, epochs) |
| G9 | Writes never starve (one write per 8 reads) |
| G10 | The game thread blocks on disk only in `shutdown()`, after ticks stop; `open_world` runs before the game thread starts |
| G11 | No completion is lost: requests to a dead worker complete synchronously, and its pending writes are counted as lost |
| G12 | Once shutdown starts, no new player enters the game |

### Backpressure

- Chunk loads in flight: at most `max(5, (2(vd+1)+1)²/5)` per player (105 at view distance 10,
  Paper's automatic value) and 512 overall, which bounds the inbox at about 30 MB.
- Autosave pauses while more than 2048 writes are pending; unloads continue, because moving a
  chunk into a save adds no memory.
- Generation is capped at 64 chunks per tick.
- `backlog()` reports pending reads and writes and the number of dead workers; pregeneration
  waits on it.

### Dead workers and panics

Every job runs under `catch_unwind`: a load that panics completes as `Corrupt` (and the chunk is
never overwritten), a write that panics reports `Encode`. A worker loop that exits any other
way than through shutdown trips a drop guard: the worker is marked dead, its pending writes move
to `lost_writes`, and later requests routed to it complete synchronously
(`Corrupt{"storage worker stopped"}`, `ChunkSaveFailed{Shutdown}`, ...). Pregeneration stops
with `StorageFailed` when a worker is dead.

### Shutdown

`shutdown(&self)` is blocking and idempotent (a second call returns an empty report). Workers
drop queued reads, drain writes, retry failed writes once, pad and fsync the regions they wrote,
and exit; the session lock is dropped last. Progress is logged every 5 s.

The server stops **network first**: the accept loop stops and a `stopping` flag makes new logins
fail, while existing connections stay open so kicks are delivered. The game thread then saves
players, kicks everyone, saves dirty chunks, saves the level and calls `storage.shutdown()`.

### Pregeneration (D18)

When `plank-pregen-radius` asks for it, a world created by this start is pregenerated before
the network binds: a `(2R+1)²` square of chunks around the spawn (radius `plank-pregen-radius`;
the default became 0, off, at M12, because vanilla 26.3 prepares no spawn chunks and Plank
generates chunks off the tick thread), whole regions
handed out in region-major order to `cpus-1` generator threads. Each chunk is submitted as
`save_chunk(CreateIfAbsent)`; the worker writes it only into an empty, unprotected slot, so
pregeneration can never overwrite anything, race-free. Threads pause while the write backlog is
above 2048 and the run waits for the backlog to drain. A stop request (`stop`, Ctrl-C or a
termination signal) sets a cancel flag: submitting stops, the backlog drains, the storage shuts
down cleanly and the server exits without binding the network. Pregeneration does not resume on a later start.

### Folia

Completions carry their key, so in M13 the single inbox can become a router that forwards each
completion to the region owning the chunk, without changing the port. Region threads can submit
directly because the port is `&self + Sync`.

## Rejected alternatives

- **A `&mut self` polling port** (the game thread calls `poll()` each tick). Pregeneration
  threads and future region threads could not submit without a lock around the whole storage,
  and completions would need a second delivery path next to the inbox.
- **`Arc<Chunk>` snapshots.** Every mutation of a chunk shared with a pending save would copy the
  whole chunk, or the game would have to wait for the worker; per-section `Arc`s copy only what
  changes.
- **Deep clones for every save.** About 11–60 KB copied per chunk on the game thread, up to 24
  times per tick during autosave.
- **Shadow copies** (the game writes into a second chunk that the worker swaps in). Doubles
  memory for every loaded chunk and needs synchronisation on the hot path.

## Consequences

- The game thread never waits for the disk while ticking; storage cost shows up as backlog, not
  as MSPT.
- The engine is more code than a synchronous store, and correctness depends on the worker-side
  sets and maps; the storage engine tests (1000 random saves across 16 regions, fault injection,
  dead workers) cover them.
- One worker decodes a whole hot region; a decode pool can come later without changing the port.
