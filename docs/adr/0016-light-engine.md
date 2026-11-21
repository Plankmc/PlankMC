# ADR 0016: Light engine

- Status: Accepted (2026-11-18)

## Context

Until M8 Plank had no light engine. A chunk loaded with trusted Starlight light from a Paper
world kept that light verbatim; every other chunk got a simple fill (full sky light above the
highest block of each column, nothing else). That is exact for classic flat terrain and wrong
for light sources, water, leaves, overhangs and anything that crosses a chunk border. Once M7
lets players edit blocks, every edited chunk would lose its light after a save and reload, and
players at the edge of their view would never receive light updates.

Paper does not run vanilla's light engine. Its Moonrise patch replaces it with **Starlight**:
per-section nibble arrays with states (`Null`, `Uninit`, `Init`, `Hidden`), breadth-first increase and decrease queues of packed 64-bit entries, and per-chunk
emptiness maps that decide which sections carry light at all. The light *levels* are the usual
ones, but the section *states* decide the masks of light packets and what is saved, and they
depend on Starlight's exact bookkeeping. Byte parity with Paper therefore needs Starlight's
algorithms, not just correct light.

Starlight as shipped in Paper is part of Paper's GPLv3 code base: its author is not among the
contributors who released their Paper contributions under MIT (the details are in
`THIRD_PARTY_NOTICES.md`). GPLv3 is Plank's license (ADR 0007), and ADR 0006 allows porting GPL
code from Paper patches with attribution.

## Decision

### Port Starlight into `plank-world` (design D32)

- The engine is a module tree of `plank-world` (`src/light/`), not a crate of its own: it works
  on chunks and sections, and it stays domain code (`#![forbid(unsafe_code)]`, no I/O, no
  clock, deterministic). Modules: `storage` (nibbles and their states), `table` (per-state
  facts), `queue`, `engine` (working set, increase and decrease), `block`, `sky`, `empty`
  (section emptiness and the 3×3×3 rule), `edges` (edge checks and neighbour pulls), `relight`
  (batch relighting) and `pending` (below).
- Every ported file starts with "Ported from Starlight (Moonrise) by Spottedleaf, as shipped in
  Paper 26.3 (`0003-Moonrise-optimisation-patches.patch`), GPLv3.", and
  `THIRD_PARTY_NOTICES.md` lists the port.
- What decides which positions are written, and so which nibbles become `Init`, is kept
  verbatim: the 64-bit queue entry layout, the direction order (+X, −X, +Z, −Z, +Y, −Y) and FIFO
  queues. A write to an `Uninit` nibble makes it `Init` even when it writes 0.
- One copy per nibble: Plank lights on the game thread, so Starlight's single-writer,
  multi-reader double buffer is not needed.
- No `unsafe` and no shared mutable borrows: for each operation the caller moves the light of
  the 5×5 chunks around the chunk in question into an owned working set (`LightArea`), the engine
  reads blocks and writes light at radius 1 and reads emptiness maps at radius 2, and the caller
  moves everything back. The same shape suits a region (M13) that owns its neighbourhood.
- The engine is generic over a `LightTable` (emission, dampening, the conditional-opacity flag
  and six face masks per state). The production table comes from the data probe's tables
  (ADR 0013); tests use synthetic tables. Dimensions without sky light run the block engine
  only.

### Pending order (D33)

Paper collects a chunk's changed positions in a Java `HashSet<BlockPos>` and the engine walks
them in that set's iteration order. Plank's pending set reproduces that order (the position
hash, `HashMap`'s hash spreading, power-of-two tables growing at a load factor of 0.75), so the
same nibbles flip to `Init` and the packet masks match. Java's tree bins are not reproduced:
they need nine positions of one chunk sharing their low hash bits.

### Lighting loaded chunks (D34)

- The chunk codec and the generators return unlit chunks; the simple fill survives only as a
  test oracle.
- The chunk manager lights every chunk that becomes ready, at most `[light] chunks-per-tick`
  (default 32) per tick, first ready first. Like Paper's LIGHT step, lighting needs no lit
  neighbours: a chunk is lit with whichever neighbours are already lit, and neighbours lit later
  write into it and check its edges.
- A chunk whose light was trusted from disk gets Starlight's load-time treatment instead
  (emptiness maps, the 3×3×3 set of initialised nibbles, edge checks).
- A neighbour that is not lit (or not loaded) is unknown, not dark: an edge check does not lower
  a position whose expected level was computed with it; it still raises one. Paper never meets
  the case (its LIGHT step has the 8 neighbours loaded, and a chunk loaded with trusted light is
  readable at any load status), but Plank lights the outermost loaded ring without the ring
  beyond, where Starlight's rule would darken the outer faces of the loaded square for good. The
  missing chunk's own edge checks cover those positions once it is lit; with every neighbour
  present the engine is Starlight's.
- A chunk is sent once it and its 8 neighbours are lit, so its light is complete when a client
  first sees it. The loaded square needs no extra ring: the outermost sent chunks are one ring
  inside it.
- Pregeneration lights each region with a one-chunk margin and writes it with trusted light
  while `write-trusted` is on (the default, below); with it off it writes unlit chunks.

### Incremental light (D35)

- `set_block` records light work only when the light properties of the old and new state differ
  (emission, dampening, or either uses its shape for light occlusion) or a section turns empty
  or non-empty.
- One light pass per tick (step 6d of [ADR 0015](0015-block-interaction.md)) hands each chunk's
  work to the engine, first changed chunk first. Work for chunks that are not lit yet is
  dropped, as Paper ignores chunks below LIGHT: their lighting sees the change anyway.
- Each chunk holder keeps the sky and block light sections that changed. The next broadcast
  sends one `light_update` per holder with exactly those sections, before that holder's block
  updates, and only to players for whom the chunk is a border chunk (one of its 8 neighbours was
  not sent to them), whether the chunk ticks or not. A Paper capture showed both rules. Interior
  chunks are relit by the client from the block updates.

### Persistence (D36)

- Reading is unchanged from M3: light is trusted only when `isLightOn` is present and
  `starlight.light_version` is exactly 10, with per-section states deciding each nibble.
- New `plank.toml` setting `[light] write-trusted`, **on by default** (see the last bullet).
  Off: the light Plank's
  engine computed is written without Starlight states, so Paper and vanilla relight those
  chunks when they load them; a chunk whose trusted Paper light the engine changed is rewritten
  the same way, so a stale trusted copy never stays on disk. On: computed light is written in
  Starlight form (`isLightOn:0b`, `starlight.light_version:10`, section states) and trusted on
  reload. Plank never writes `isLightOn:1b`, which would make vanilla trust light without
  Starlight's states.
- The default stayed off until the world lab's relight and edit runs showed no light
  difference against Paper. At the M7+M8 close they did (Paper noise terrain of radius 12
  relit in both orders: 441 interior chunks equal; the edits script equal on disk, in the
  rejoin and at the border; a Plank flat world written trusted and read by Paper equal), once
  the two rules of the next bullets were in place, so the default is **on**.
- A chunk's light counts as changed, and the rules above apply, only when it differs as saved
  from what it held before the engine operation: a section's saved state or a level. Starlight's
  change notifications, which also count a level written and restored or rewritten with the same
  value, still decide the `light_update` packets.
- A block change that needs no light work (the same light properties, no section whose
  emptiness flips) keeps the chunk's light origin: its light still matches the blocks. One that
  needs light work makes the light computed until the light pass has run it; with
  `write-trusted` the pass then makes it trusted again even when the light ended up as it was
  (a redstone lamp switched off and back on within one tick). The M9 world lab's observer clock
  found both cases: its chunks were saved untrusted while Paper's light was known.

## Consequences

- Light levels and section states match Paper's: relighting the committed Paper fixture chunks
  whose neighbourhood is known reproduces the light Paper saved byte for byte, states included,
  and flat worlds are unchanged.
- Light is deterministic and follows block updates by exactly one pass: a block changed by a
  packet or a command reaches players one tick before its `light_update`, where Paper's
  asynchronous engine varies. The differential tests compare light by content, not by tick.
- Lighting runs on the game thread inside a per-tick budget; its cost is tracked by the light
  benchmarks in `plank-world`.
- The ported files are GPLv3 with their attribution; they must not be relicensed or moved into
  code with another license.
- With `write-trusted` on (the default), Paper trusts the light Plank saved and does not relight
  those chunks; turned off, Paper relights them. The one known gap is light near the edge of
  the loaded area (Paper always holds one more ring of chunks with their disk light): a block
  change there can clear light that came from a chunk that is not loaded, and a save before
  that chunk is lit keeps the lower light.
- Loading a Paper world and looking around rewrites no chunk, as with Paper: trusted light at the
  edge of the loaded area keeps what came from beyond it, and light that ends up as it was is not
  saved again.
- The engine also carries Starlight's batch relighting (behind Paper's `/paper fixlight`), tested
  against lighting chunk by chunk; Plank has no command for it yet.
