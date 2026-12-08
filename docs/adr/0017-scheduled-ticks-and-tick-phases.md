# ADR 0017: Scheduled ticks and tick phases

- Status: Accepted (2026-11-20)
- Amends: [ADR 0015](0015-block-interaction.md) (scheduled ticks now run; its tick order gains
  M9's phases)

## Context

Until M9 Plank recorded the scheduled ticks that shape updates and placements request and saved
them in vanilla's `block_ticks` / `fluid_ticks` form, but never ran them (ADR 0015): floating
sand stayed, water was static and neighbour updates reached no block. M9 makes the world move.
Its scope (design D1) is the tick foundation, the scheduled block and fluid ticks with their
runner, the chunk ticking levels, the game-loop phases, block events, the random-tick mechanism,
the block-entity ticker list and the trigger of precipitation, plus what those drive: fluids,
redstone and pistons ([ADR 0018](0018-fluids-redstone-and-live-block-entities.md)). Everything
that grows, spreads, decays, burns, melts or cooks is M9b; falling blocks wait for M10 (their
ticks run and do nothing).

Order is the hard part. Redstone, pistons and fluids are observable in the order of their
updates: which tick runs first, which chunk's tick wins a tie, in which game tick a client
receives a packet. Paper with its default configuration is the oracle (D2, as in M7): whatever a
vanilla client can see follows Paper, plugin events are not modelled, and a deliberate deviation
gets a row in [`known-differences.md`](../known-differences.md) and a pin in its suite. The Paper
and Spigot settings M9 touches are hard-wired to Paper's defaults (`water-over-lava-flow-speed`
5, `redstone-implementation` VANILLA, `allow-piston-duplication` false,
`allow-permanent-block-break-exploits` false, `disable-ice-and-snow` false), except the two tick
caps.

Spikes against a throwaway Paper 26.3, frozen and stepped one tick at a time, answered the open
questions before any code was written: the ticking areas (S5), client updates outside them (S2),
saved tick lists across saves, restarts and unloads (S8) and frozen stepping (S7). Where a spike
contradicted the design, the decision below carries the amended rule.

## Decision

### Tick store (design D3)

- `plank_world::TickList` is vanilla's per-chunk tick container: the pending list as loaded
  (never runnable), a min-heap ordered by (trigger, priority, sub-tick), and a key set of
  `(type, position)` covering both.
- `schedule` drops a tick whose key exists, so a tick pending from disk also blocks a new tick
  of its key; `poll` frees the key; `unpack(now)` turns each pending tick into
  `trigger = now + delay` with sub-ticks −n … −1 in list order, drops the pending list, and does
  nothing on later calls; `pack(now)` writes the pending list unchanged, then the queue in
  sub-tick order with `delay = trigger − now` saturated to `i32`. Duplicates inside a saved list
  are all kept and all run.
- Tick types are numeric in memory: the `minecraft:block` registry id for block ticks and the
  `minecraft:fluid` id for fluid ticks (`flowing_water` and `water` are different types). Names
  exist only in the Anvil codec, which drops unknown ids as before.
- Scheduling, unpacking or running a tick never marks a chunk unsaved: vanilla's tick containers
  only notify the level's tick index. The lists are saved with whatever else changes the chunk.
  (The first gate found the opposite rule rewriting every chunk of a Paper terrain world whose
  saved ticks were unpacked while a spectator looked around.)
- S8 confirmed the layout: a save writes the pending ticks exactly as loaded, then the queued
  ticks by sub-tick, with negative, zero and positive delays; pending ticks do not age.

### Runner (D4)

- `LevelTicks`, one for block ticks and one for fluid ticks, kept in `WorldContext`: an index of
  the next trigger of every registered chunk. A tick phase collects from the chunks whose head is
  due **and** that are block ticking (a due chunk that does not tick keeps its index entry),
  merges the chunk heads by (priority, sub-tick), each chunk yielding its ticks in drain order,
  stops at the cap, re-indexes the leftovers, and then runs the collected ticks in order.
- A block tick runs only if the block at its position is still the tick's block
  (`BlockBehaviour::tick`); a fluid tick only if the position's fluid type is exactly the tick's
  (`BlockBehaviour::fluid_tick`). Mismatches are consumed silently. A collected tick is no longer
  scheduled (`has_scheduled_tick` is false), but `will_tick_this_tick` stays true until it runs;
  torches and diodes read both.
- Ties of (priority, sub-tick) between chunks, possible only for ticks unpacked in the same
  tick, are broken by ascending packed chunk position. Paper's order comes from its hash maps
  and priority queue; this is a known difference (`differential_ticks` pins it).
- `schedule_tick` keeps vanilla's semantics: the sub-tick counter advances even when the tick is
  dropped, `trigger = game_time + delay`, and a tick for a chunk without a tick container is
  dropped. When
  the new tick becomes its chunk's head the index moves, so a fluid tick due now that a block
  tick schedules runs in the same tick's fluid phase.
- The caps come from `plank.toml`: `[ticks] max-block-ticks` and `max-fluid-ticks`, Paper's
  65 536 by default and at least 1. Ticks over the cap stay due and run first in the next tick.

### Ticking levels (D5, amended after S5)

- With the tick distance `T = min(simulation distance, view distance)`, a chunk is **entity
  ticking** when its Chebyshev distance to a player's chunk is at most T and every chunk of its
  5×5 neighbourhood is Ready and lit (Paper's FULL); it is **block ticking** within T + 1. The
  areas are Paper's squares (S5: 441 and 529 chunks at view and simulation distance 10, 81 and
  121 at 10 and 4, 169 and 225 at 6 and 6, 25 and 49 at 2 and 2), and random ticks happen
  exactly in the entity-ticking set. M3 already loads the square Chebyshev ≤ view distance + 2,
  Paper's FULL area, so the 5×5 test never cuts a corner and the load area did not change.
- The entity-ticking chunks are an ordered list in Paper's order (appended, removed by moving
  the last entry into the hole, the chunks that join in one update added nearest to a player's
  chunk first, by squared Euclidean distance as Paper's player chunk loader queues them, ties in
  packed-key order; amended in M11b, where natural spawning walks this list);
  block ticking is a set. Both are recomputed in step 5b when a player joins, leaves or changes
  chunk, the tick distance changes, or a holder becomes Ready, is lit or unloads.
- Transitions: a chunk's two tick containers register with the runners when it becomes Ready;
  its pending ticks unpack the first time it is block ticking, in 5b after the block-tick phase,
  so a saved tick with delay t runs in tick N + max(t, 1), as S8 measured; at unload (step 5)
  its ticks are packed into the save with the current game time, and 5b unregisters it.
- Block ticking runs scheduled ticks, block events and block-entity tickers; entity ticking runs
  random ticks, the precipitation trigger and item entities (M7's "3×3 Ready" rule for item
  physics is gone).
- Not modelled, and recorded as known differences: after a 42-chunk teleport Paper kept running
  the old chunk's ticks for about 10 s, until it unloaded, and kept a chunk the player walked
  one chunk away from ticking for at least five frozen steps (cause unknown); Plank stops at the
  first update after the chunk leaves the square. Paper unloads nothing while frozen; Plank's
  unload delay counts frozen ticks. Paper treats view distance 2 as 3.

### Client updates outside block ticking (D6, dropped after S2)

The design proposed dropping block changes in chunks that do not block tick. S2 showed that
Paper sends `block_update` and `section_blocks_update` for every chunk a player has, block
ticking or not, so there is no gate: block changes keep M7's behaviour.

### Phases (D7)

Vanilla's level tick mapped onto `GameState::tick`, keeping the existing step labels:

| Step | Work | Gate |
|---|---|---|
| 1–4 | Tick rate, game time + 1, clocks, weather; keep-alives; command throttles; disconnects; joins | — |
| 5 | Chunk lifecycle: unloads (ticks packed with the current game time), loads, generation, lighting, autosave | — |
| 5a | `handling_tick` set; block ticks, then fluid ticks | Runs |
| 5b | Ticking-level update and transitions: register, unpack, unregister, live block-entity drops, ticker additions | Always |
| 5c | Random ticks and the precipitation trigger over the entity-ticking list | Runs |
| 6a | Outbox drain 1 (sounds and level events of packets, 5a and 5c in push order), item spawns, `light_update`, block-change broadcast | Always |
| 6a′ | Block events, then outbox drain 2 (their sounds, then the `block_event` packets); `handling_tick` cleared | Runs |
| 6b | Digging, item entities, chunk batches, tracking, menus, container validity, recipes, item sync | — |
| 6b′ | Block-entity tickers, then outbox drain 3 | Runs |
| 6d–9 | Light pass, saves, acknowledgements, flush | — |

- "Runs" means the tick rate manager runs normally: `/tick freeze` stops those phases, `/tick
  step` and sprints run whole ticks. A frozen server still loads chunks and broadcasts changes
  every tick.
- Changes made in 6a′, 6b and 6b′ are broadcast at the next 6a, as in vanilla. Packet handlers
  keep running between ticks and flush their own outbox at once. Each drain sends only what its
  own phase pushed.
- S7 confirmed the rules on Paper: a tick scheduled while frozen runs after its delay counted in
  steps (game time advances only on steps), and a note block clicked while frozen sounds at the
  first step, its sound before its `block_event`.

### Block events (D8)

- `BlockEvents` in `WorldContext`: an insertion-ordered set of `(position, block, b0, b1)`;
  queuing an equal record does nothing.
- Step 6a′ takes the first record again and again: a record whose chunk is not block ticking is
  parked and put back at the end after the pass (never saved); otherwise, if the block at the
  position is still the record's block, its `trigger_event` hook runs, and only when it returns
  true is the event pushed to the outbox. Records queued during the pass run in the same pass.
- The application sends the `block_event` to players within 64 blocks (squared distance from the
  player to the block's corner), in player-list order, after the block-change broadcast.
- Producers in M9: pistons, note blocks, bells, and the lid counts of chests, ender chests and
  shulker boxes, which moved from M7's direct outbox push onto the queue: they now wait while
  frozen and follow the block updates, as in vanilla.

### Block-entity tickers (D9)

- `BlockEntityTickers` in `WorldContext`: one list in insertion order. A ticker added during the
  pass waits in a pending list appended at the next pass; one added elsewhere is appended at once.
  One slot per position, rebound in place when the block entity there is replaced by another
  ticking one; dropped when its block entity is removed and when its chunk unloads.
- A ticker runs only while the game runs normally and its chunk is block ticking. The ticking
  kinds in M9 are `minecraft:piston` (moving pistons) and `minecraft:crafter`.
- Block entities present at load are registered at 5b in Plank's (y, z, x) order, where vanilla
  walks the chunk's hash map: a known difference that orders only block entities saved
  mid-tick. M9b revisits it for hoppers.

### Random ticks (D10)

- Paper's per-section model (Moonrise): each section keeps the list of its positions whose state
  ticks randomly (a `RANDOM_TICKS` block flag from the data probe), updated on every write and
  rebuilt when a section is built from its containers. The list is derived state, outside
  `Section` equality.
- Per entity-ticking chunk in list order: the precipitation trigger (D11), then, when
  `random_tick_speed` is positive, for each section from the bottom up that lists a position,
  `random_tick_speed` draws of `next_int() & 4095` from the level's `SimpleRandom`; an index below
  the list's length ticks that position through `BlockBehaviour::random_tick`, which gets the
  same random. There is no separate fluid random tick: lava is picked once like any block.
- Outcomes are unseeded on both servers, so they are compared statistically or by their end
  state. M9's consumer is lit redstone ore going out (the test vehicle); lava's random tick is a
  hook that does nothing until M9b brings fire.

### Precipitation trigger (D11)

Per entity-ticking chunk, before its random ticks: `random_tick_speed` draws of
`next_int(48) == 0` from `SimpleRandom`; each hit takes a column from the level's position LCG
and calls `precipitation::tick_column`, an M9b hook that returns at once. M9 draws Paper's
numbers so that M9b changes nothing else. `BlockBehaviour::handle_precipitation` exists with a
no-op default.

### Randomness (D12)

`WorldContext` holds three random sources, seeded by the application from the clock:

- the level random (`LegacyRandom`, Java's 48-bit LCG): block ticks, the pitches of note-block,
  piston, door and comparator sounds, dispenser slot choice and item spread, lava's draw (ADR
  0018); the containers' private random of M7 moved here;
- `SimpleRandom` (Moonrise's: the same LCG constants, `next_int()` the top 32 bits,
  `next_int(bound)` by multiply-and-shift without rejection): random ticks and the
  precipitation trigger;
- the position LCG (vanilla's `randValue`): the column of a precipitation hit.

Sound seeds still come from the application.

### Rules and environment snapshot (D13)

`WorldContext.rules` (`random_tick_speed`, `water_source_conversion`, `lava_source_conversion`)
and `WorldContext.environment` (`fast_lava` and `water_evaporates` of the level's dimension type)
are refreshed from the game rules and the dimension each time the application builds a
`LevelBlocks` view, so a `/gamerule` between ticks applies to the next handler, as in vanilla.

### Ticks M7 already schedules (D14)

Every tick M7 records gets its vanilla body: leaves recompute `distance` (decay is M9b); sugar
cane, cactus, chorus plants and flowers break with drops when they cannot survive; farmland and
dirt paths turn to dirt (players are not pushed up: M10); scaffolding recomputes its distance
and bottom (destroyed with drops where vanilla destroys it; where vanilla makes it fall, nothing
happens); falling blocks (sand, gravel, concrete powder, anvils, dragon eggs, suspicious sand
and gravel) do nothing. The water ticks of waterlogged blocks run the fluid engine.

### Phase driver (D38)

`plank_game::world::level::{scheduled_ticks, random_ticks, block_events, block_entities}` run
the runner, random ticks with the precipitation trigger, block events and tickers over any
`BlockWorld`; the application calls them at 5a, 5c, 6a′ and 6b′. `handling_tick` is set at the
start of `scheduled_ticks` and cleared at the end of `block_events`. `MemoryWorld::step(n)` runs
the four phases in that order with every chunk entity ticking, so every domain package tests
tick-by-tick behaviour in process.

## Consequences

- Scheduled ticks saved by either server continue on the other: the lists are vanilla's, in
  vanilla's order, and `differential_ticks` restarts each server on its own save and on the
  other's.
- Tick-by-tick behaviour is tested in process on `MemoryWorld::step` and against Paper with both
  servers frozen and stepped with `/tick step 1` (`plank_testkit::tick_cases`, see
  [`testing.md`](../testing.md#ticks-fluids-and-redstone-m9)).
- `/tick freeze` stops scheduled ticks, random ticks, block events and tickers, and nothing else:
  chunks still load and changes are still broadcast. Container rechecks are real scheduled ticks
  (ADR 0018), so they freeze and are saved too.
- Random outcomes are unseeded on both servers; suites compare end states and rates, never
  random sequences.
- The phases run over any `BlockWorld`, so an M13 region can drive its own chunks through the
  same functions. Cross-chunk order (the tie rule, the entity-ticking list) is a property of one
  level today; regions will need a rule of their own.
- M9b plugs into the hooks left with defaults: `random_tick` for growth, `tick` for coral, fire
  and frosted ice, `handle_precipitation` and `precipitation::tick_column`, and more ticker
  kinds (furnaces, campfires, brewing stands, hoppers).
