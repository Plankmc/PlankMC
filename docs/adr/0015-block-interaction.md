# ADR 0015: Block interaction

- Status: Accepted (2026-11-18); amended by [ADR 0017](0017-scheduled-ticks-and-tick-phases.md) and
  [ADR 0018](0018-fluids-redstone-and-live-block-entities.md) (M9: scheduled ticks run, blocks
  react to neighbour updates and redstone)

## Context

M7 lets players break and place blocks, edit signs, open containers and drop and pick up items.
In vanilla this behaviour is spread over the level's `setBlock`, the chunk's state writes,
about two hundred block classes, the player's game-mode handler, the neighbour updater, the
loot tables and the item entity. Paper changes several parts a vanilla client can see: digging
is timed by the wall clock, placement captures its block changes and replays them (with the
place sound at the clicked block), and limiters and kicks guard the packets.

Plank needs these rules in the domain ([ADR 0014](0014-items-and-game-domain.md)), one place
through which every rule changes blocks (the seam regions will need in M13,
[ADR 0004](0004-tick-drivers-and-regions.md)), and parity with Paper wherever a client can tell
the difference, without the systems that come later (redstone and scheduled ticks in M9,
entities in M10/M11).

## Decision

### Parity rule (design D37)

Plank follows Paper wherever a vanilla client can see it: the digging clock, the placement
order and sound position, extra slot resends, rate limits and kicks, sanitising, remainders. A
Paper behaviour Plank intentionally does not copy gets a row in
[`known-differences.md`](../known-differences.md). Behaviour that only plugins can observe (Bukkit
events) is not modelled; without plugins nothing is ever cancelled.

### One mutation seam (D6)

- `plank_game::world::BlockWorld` is the only way game rules read and change blocks. Its storage
  half (read a state, write a state, block entities, whether a position is loaded, players
  obstructing a box) is implemented by the application over the loaded chunks; a chunk that is
  not ready counts as unloaded (reads give air, writes are refused). Its rules half
  (`set_block`, `destroy_block`, `remove_block`) is written once in `plank-game` after vanilla's
  `Level.setBlock` and `LevelChunk.setBlockState`.
- Side effects go to a `WorldEvents` outbox in push order: sounds, level events, block events,
  crack stages, drop and item spawn records, scheduled ticks, the updater's cap warning. Light
  work (ADR 0016) and the sections whose points of interest changed are kept apart because other
  steps consume them. The application drains the outbox each tick.
- Commands (`/setblock`, `/fill`), digging, placement and containers all go through the seam;
  tests use an in-memory implementation (`MemoryWorld`).

### `set_block` and updates (D8–D11)

- Vanilla's flag table and update limit (512). Neighbour and shape updates go through a port of
  the behaviour of vanilla's collecting neighbour updater (a layered stack, so a cascade started
  by one neighbour finishes before the next neighbour is updated), with Paper's cap
  `max-chained-neighbor-updates` (read from `server.properties`, default 1 000 000; one warning
  past the cap).
- Shape updates run fully, in vanilla's direction order (west, east, north, south, down, up):
  fences connect, door halves and torches pop off. Neighbour updates (order west, east, down,
  up, north, south) are queued and dispatched, but `neighborChanged` is a no-op for every block
  until M9.
- Scheduled ticks requested by shape updates and placements are recorded per chunk,
  deduplicated per position and type like vanilla, and saved in vanilla's `block_ticks` and
  `fluid_ticks` form after the loaded ones. None runs before M9; Paper runs them when it opens
  the world.
- No block reads redstone power at placement (D10): a partial power model would be wrong in
  other ways.
- Sections whose blocks changed are reported to storage, which rewrites them `Valid:0b` in
  `poi/` ([ADR 0010](0010-entities-and-poi.md)).

### Tick order (D7)

Block changes are broadcast early in the next tick, like vanilla's chunk holder broadcast, and
acknowledged at its end:

1. **6a** the outbox's packet side effects, the item spawns and drops they record, then per
   chunk holder its `light_update` (from the previous light pass), its `block_update` or
   `section_blocks_update` per section and the `block_entity_data` of changed blocks;
2. **6b** digging (wall-clock progress, delayed destroys), item entity physics and pickup,
   chunk batches and entity tracking, open menus and equipment, container validity and lid
   rechecks, recipe unlocks;
3. **6c** item entity removals and trackers;
4. **6d** the light pass over the tick's light work;
5. **9a** one `block_changed_ack` per player with the highest sequence seen, right before the
   flush.

Changes made in 6b reach players with the next tick's broadcast, as in vanilla. Inbound packets
are still handled between ticks.

### Breaking follows Paper (D12)

- The digging clock is the loop's monotonic milliseconds divided by 50, taken once per tick, so
  a STOP is judged by real elapsed time even when the server runs slowly; a delayed destroy
  measures elapsed time (Paper's fix of vanilla's bug).
- Progress per tick uses the extracted hardness (ADR 0013), the held item's `tool` component,
  Efficiency, the `block_break_speed` and `submerged_mining_speed` attributes and the
  off-ground division by five. Status effects do not exist yet.
- Game modes, adventure `can_break`, game-master blocks (op level 2), spawn protection (only
  with a non-empty op list; operators exempt), Paper's acknowledge-and-ignore for unloaded or
  out-of-range positions, the negative-sequence kick, crack stages to other players within
  32 blocks and level events 2001, 2019 and 2020.

### Placement follows Paper's capture and replay (D13)

- While an item is used, block writes are captured: the chunk is written, but client, neighbour
  and shape updates wait, and `onPlace` runs only for blocks with a block entity. Then each
  captured position is replayed in order: `onPlace` for the others, the client update, the
  neighbour and shape updates.
- The place sound plays at the centre of the clicked block for everyone but the placer (Paper);
  a sign whose front is empty opens its editor; the clicked block and the block next to the
  clicked face are always resent; the build limit sends its overlay twice.
- Paper's `use_item_on`/`use_item` limiter (more than nine packets in one 300 ms window: the
  rest are dropped before the acknowledgement) and the use order of vanilla's game-mode handler
  (block use first, unless sneaking with an item; then the item).
- Only players obstruct a placement: stored mobs are not loaded, and item entities never
  obstruct.

### Behaviour families (D14)

Every block maps to a family with parameters (axis from the clicked face, facing rules,
wall/floor/ceiling attachment, stairs, slabs, doors, connections, counters, plants on their
soil, ...), keyed by the vanilla class name the data probe records. A unit test requires every
probe class to be either mapped or listed in `DEFERRED` with the milestone that implements it.
A deferred block places its default state and reacts to nothing, like vanilla's base block. The
family hooks are vanilla's placement state, survival, replacement and shape update;
`setPlacedBy` (the second half of doors, beds and tall plants) lives with the placement code,
because Paper captures its writes.

### Signs and placed block entities (D15)

- Every block entity `set_block` creates, whatever placed the block, gets vanilla's saved key
  set for a fresh entity of the types a builder places (the fields of spawners, command blocks,
  crafters, vaults and sculk sensors are not modelled yet); a placed item then adds its
  components (`block_entity_data` first; types that need operators only for a creative
  operator).
- Signs: the editor right is kept per sign and, as in Paper, never expires by distance;
  `sign_update` strips formatting codes, is refused on waxed signs and for players without the
  right, and a refused update resends the sign to the sender within 32 blocks (Paper). Dyes,
  glow and ink sacs and honeycomb apply as in vanilla.
- Loading validates block entities (unknown ids, or a block without that block entity type, are
  dropped with a warning), and block entities past the 750th in a chunk with an update packet
  are sent apart, as in Paper.

### Drops (D16)

A loot engine in `plank-game` runs the 1 201 vanilla block loot tables with every condition,
function and number provider they use, drawing from vanilla's random algorithms: one
Xoroshiro128++ sequence per `random_sequence`, seeded from the world seed, and the level's
legacy random for scatter and spawn offsets. There are no explosions, so explosion conditions
pass. Broken containers scatter their contents like vanilla; shulker boxes keep theirs in the
item. Experience orbs and silverfish from infested blocks are not spawned (M10, M11).

### Item entities and their storage (D26, D27)

- A minimal `minecraft:item` entity: vanilla's spawn positions, velocities, pickup delays
  (10 ticks, 40 when thrown by a player), `Owner` and `Thrower`; gravity, drag, ground friction
  and a per-axis sweep against the extracted collision boxes; pickup on contact into the
  inventory with vanilla's insertion rules and Paper's packet order; despawn at age 6000. No
  merging, fluids, bobbing or hopper pickup.
- Entity ids come from the tracker's allocator; items are paired, moved and removed with the
  vanilla packets.
- Entity chunks follow ADR 0010: the entity slot is read in the same IO job as the terrain;
  `minecraft:item` entities with a decodable `Item` are simulated; every other entity stays
  opaque, byte for byte, in disk order; new items are appended; a list that became empty clears
  the slot once; a refused or unreadable entity chunk is never written. New items are saved with
  vanilla's key set.

## Consequences

- What a client sees when breaking, placing and editing signs matches Paper closely enough for
  differential tests to compare packets directly; the remaining differences are pinned in the
  suites and listed in the known differences.
- Worlds edited by Plank stay valid for Paper: scheduled ticks and POI sections are saved so
  that Paper resumes or rebuilds them, and entities Plank does not simulate are untouched.
- Until M9, nothing reacts to redstone, scheduled ticks never fire and neighbour updates reach
  no block: floating sand stays, water is static. M9 fills in `neighborChanged`, the tick runner
  and the power model behind the same seam, without changing callers.
- The seam is region-ready: a rule sees only `BlockWorld` and its outbox, never the server state,
  so an M13 region can lend its own chunks.
- The family table is a hand-written port: each family is tested against hand-computed vanilla
  expectations, and a few behaviours are not compared with Paper yet (see the known
  differences).
