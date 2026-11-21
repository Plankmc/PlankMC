# ADR 0018: Fluids, redstone and live block entities

- Status: Accepted (2026-11-20)
- Amends: [ADR 0015](0015-block-interaction.md) (neighbour updates reach blocks; blocks read
  redstone power at placement; container state moves from the application into the domain)

## Context

With scheduled ticks running ([ADR 0017](0017-scheduled-ticks-and-tick-phases.md)), M9 adds what
they drive: water and lava with buckets, redstone and pistons, dispensers, droppers and the
crafter (design D1). Paper with its default configuration stays the oracle (D2). Three things
shape the design:

- **Block-entity state has many readers.** Comparators read container contents, droppers and
  crafters insert into containers nobody has open, dispensers take items out, pistons keep their
  moving state in a block entity, and menus edit the same contents. In M7 the application held a
  decoded copy of an open container (`BlockContainer`, flushed on close), so a comparator would
  have read stale NBT and a dropper could not reach a container's live contents.
- **Redstone order is observable.** Vanilla's wire evaluator updates its neighbours in the
  iteration order of a Java `HashSet` of block positions, and pistons walk a `HashMap`; the
  update order, and so which block reacts first, depends on those orders. Paper serves the
  `minecraft:neighbor_updates` debug channel to operators, which lists every update as it starts:
  an exact, position-by-position oracle (spike S1).
- **Paper changes vanilla where a client can see it**: pistons (S3, S4, compared with the
  official server jar), the sponge (SP2), the trapdoor's wire break and the containers' delayed
  close (S9, S10).

## Decision

### Live block-entity store (design D15)

- The decoded state of block entities lives in the domain:
  `plank_game::block_entity::BlockEntityStore`, a field of `WorldContext`, so it lives as long
  as the level (in the application's `BlockChanges` and in `MemoryWorld`). Per chunk, per local
  position, an entry holds the block entity kind, a generation and the live state: container
  contents (chests of every kind, trapped chests, barrels, shulker boxes, dispensers, droppers,
  hoppers) with their opener counter, shulker lid and change count; an ender chest's opener
  counter; a moving piston; a crafter.
- Entries are decoded lazily on first access when the block entity's type is the one the block
  expects, never at load, and dropped for a whole chunk at unload (5b).
- Invalidation contract: the raw `BlockWorld` mutators `block_entity_mut`, `put_block_entity` and
  `take_block_entity` drop the entry at their position in both implementations, so `set_block`'s
  block-entity removal and creation, `/setblock` NBT merges and placement components invalidate
  it. An invalidated entry stays readable by its generation until the application's menu
  validity pass, like a removed block entity that an open menu keeps showing in vanilla.
- Write-through: every committed change re-encodes the kind's owned keys into the NBT at once
  (`Items` with M7's rules, locked slots included; the moving piston's and the crafter's keys).
  Saves, autosaves, drops, chunk packets and Paper always see current data; saving needs no flush
  step. Opener counters and shulker lids are transient, as in vanilla.
- A commit replays the comparator notification (`update_neighbour_for_output_signal`) once per
  vanilla `setChanged` the change counted, unless the block is air; the menu engine's
  `set_changed` counts instead of setting a flag. `container_fill` gives a comparator's value (a
  chest combined with its other half).

### Menus over the store (D16)

The application's `Containers` keeps only its viewers: the target and the generations they
opened. `BlockContainer`, its decoded copy and its flush are gone. A menu operation borrows the
contents from the store (both halves of a double chest), then commits the first half and the
second, vanilla's compound-container order. A viewer whose generations no longer match (a raw
write, a replaced block, an unloaded chunk) is closed at the next 6b, as in M7. Ender chests keep
lending the player's ender items.

### Rechecks, lids and trapped chests (D17, amended after S9 and S10)

- Chests of every kind, barrels and ender chests keep their opener counter in the store. Opening
  counts, plays the first opener's sound and sets the barrel's state as in M7, queues the lid
  count through the block-event queue (ADR 0017) and schedules the recheck as a real block tick
  in 5 ticks. Closing is Paper's delayed close callback: a block tick in 1, dropped while the
  5-tick recheck is pending, so the pending recheck notices the close.
- The recheck tick counts the players within range + 4 whose menu shows the container (a
  snapshot of the viewers the application builds with each `LevelBlocks`). Every recheck queues
  the lid event, even when the count did not change: both servers send `block_event 1 1` every 5
  ticks while a chest stays open. Sounds, the barrel's state and a trapped chest's neighbour
  updates happen only on a change; a positive count schedules the next recheck.
- A trapped chest's count change updates the six neighbours of the chest, then those of the
  block below, inside the handler that changed the count (the click on open, the recheck on
  close). Shulker boxes keep M7's lid logic without a recheck, their state in the store.
- The rechecks freeze with `/tick freeze` and are saved in `block_ticks`. S10 pinned the timing:
  opened at G and closed at G + 3, the close sound and `1 0` come at G + 5; closed at G + 6, the
  close is noticed at G + 10. S9 showed that comparators hear a menu change inside the click
  handler. The blocked-chest test uses the probe's conductor flag (D33).

### Fluid engine (D18, confirmed by SP1)

- Ported behaviour, constants hard-wired with citations: the derived fluid state (never stored;
  a water or lava block with `level` 8 or more is falling), heights, sameness, replacement, the
  wall test as the union of the two collision-shape faces computed exactly on box lists
  (off-grid shapes included, memoised per shape pair and direction), the can-hold rules from the
  container table and `#washed_away_by_fluids`, the new-liquid computation (source conversion
  from the game rules and the probe's `solid`), spreading (down first, the hole rule, the
  three-side-sources rule), sideways spreading (evaluated north, east, south, west; written
  north, south, west, east), the slope search (water 4, lava 2) with its caches, and the spread
  write (water drops the replaced block's loot without a break effect; lava fizzes with level
  event 1501 and drops nothing; lava flowing down into water becomes stone with 1501).
- Lava's dead ×4 delay: one `next_int(4)` of the level random when its four conditions hold,
  then a schedule that loses to the one its `onPlace` already made. SP1 confirmed it: a rising
  flowing-lava cell is saved with delay 30 and rings grow every 30 ticks.
- Reads of neighbours in chunks that are not loaded are skipped, as in Paper (never read as
  air). Water and lava levels 9–15 read as 8.

### Liquid blocks, bubble columns and water plants (D19)

- Liquid blocks: `onPlace` and `neighborChanged` first check lava against water at up, north,
  south, west and east (obsidian from a source, cobblestone from flowing lava, basalt on soul soil
  next to blue ice, each write followed by level event 1501), otherwise schedule their fluid tick
  (Paper's flow speed equals vanilla's delay because `water-over-lava-flow-speed` is 5), and the
  bubble-column check (a block tick of the water in 20). Shape updates schedule the fluid tick
  when this cell or the neighbour is a source. Pickup of sources by buckets.
- Bubble columns: built upwards with flag-2 writes, dragging over magma, lifting over soul sand,
  re-checked every 5 ticks; their effect on entities is M10.
- Seagrass, tall seagrass, kelp and kelp plants: placement and survival in water, always water
  sources, containers that accept nothing; kelp growth and the random age of a placed head are
  M9b. The water tick of a waterlogged block is scheduled where each vanilla class schedules it,
  never for a block the family removes.

### Sponge (D20, amended after SP2)

- Paper's two-phase absorption: phase 1 searches (down, up, north, south, west, east; depth 6;
  65 accepted cells including the sponge) on an overlay that sees its own virtual writes and
  never touches the world; phase 2 replays the recorded positions in last-write order with real
  pickups and kelp and seagrass drops, then the recorded states; the sponge becomes a wet sponge
  with flag 2 and `block.sponge.absorb`.
- SP2 pinned the nesting: outside an update run (`/setblock`, a player's placement) the first
  phase-2 write runs its neighbour updates at once and the sponge's `neighborChanged` runs one
  complete nested absorption, whose own writes are collected, so nesting stops there. In a
  20×20×5 lake: 70 cells and two sounds for a command and a player alike (vanilla: 66). Paper
  is the oracle, so there is no known difference.
- Wet sponges dry only where water evaporates.

### Buckets (D21)

- `use_item` traces the exact ray clip (outline shapes; fluid modes none, source only, any,
  water), then fills (sources, waterlogged blocks, bubble columns, powder snow, with vanilla's
  filled-result rules and infinite materials) or empties (a container clicked with water first,
  replaceability from the data, the sneaking rule, one retry at the hit face, the replaced block
  destroyed with drops, the source written with flags 11, pouring into a source succeeds,
  evaporation where water evaporates). Sounds go to everyone but the user; spawn protection, the
  world border, the build height and `mayUseItemAt` refuse.
- The powder snow bucket places powder snow. Mob buckets do nothing until M11 (emptying one
  without its mob would lose the mob). Lily pads and frogspawn aim with the same clip.
- `bucket::empty_contents` and `bucket::pickup` are also the dispensers' entry points.

### Nether-only behaviour (D22)

Fast lava (delay 10, drop-off 1, slope 4), water evaporation (buckets, wet sponges) and
soul-soil basalt are coded behind the dimension attributes `fast_lava` and `water_evaporates`
and tested in process only: Plank loads the overworld only.

### Fluid ticks on disk (D23, amended after SP1)

`fluid_ticks` and `block_ticks` are compared exactly (type, position, delay, priority, list
order) in the suites and the world lab, with one rule: a `flowing_lava` tick on a cell that its
own fluid tick raised and whose `onPlace` then converted it (water at up, north, south, west or
east) carries a delay drawn from the level random (30 or 120). Only that entry's delay is
excused; its type, position, priority and list position are compared like every other entry.

### Redstone implementation (D24)

Vanilla's default evaluator only, without orientations. A world whose `level.dat` enables
`redstone_experiments` logs one warning at startup and runs vanilla redstone; Paper's
alternative implementations are not offered, and nothing in M9 is ported from them. Java's
`HashSet` / `HashMap` iteration order is reproduced where vanilla's update order depends on it,
the wire's seven-position set and the piston's vacated-position map, by
`plank_game::util::java_hash`: the `Vec3i` hash with `HashMap`'s spreading, buckets in index
order, insertion order inside a bucket, removals keeping relative order, doubling at a load
factor of 0.75 and when a bucket reaches 9 entries in a table under 64 (tree bins are detected,
not reproduced). It is checked against 810 cases printed by the JDK (S6) and Paper's traced wire
order.

### Signal core (D25)

- The signal functions over the behaviour hooks: signal, direct signal in down, up, north, south,
  west, east order stopping at 15, neighbour signal, best neighbour signal, control input.
  Conductor, signal-source and analog-output flags come from the data probe (D33); shulker boxes
  conduct only with a closed lid, read from the store. A `wires_muted` flag in
  `context.redstone` replaces vanilla's global.
- `set_block` runs the output-signal step, and `/setblock` and `/fill` share
  `update_neighbours_on_block_set`.
- Analog outputs: containers through the store; cauldrons, the composter, cakes and candle cakes,
  end portal frames, respawn anchors, beehives and bee nests, copper bulbs and copper golem
  statues from their state; chiseled bookshelves, lecterns, command blocks, sculk sensors,
  decorated pots and the crafter from their NBT; furnaces, smokers, blast furnaces and brewing
  stands from their saved `Items` until M9b. Jukeboxes (they need their M9b ticker), shelves
  (they answer only towards their front), creaking hearts and item frames read 0.

### Wire (D26)

Connections with straightening and persistent dots, per-side shape updates, indirect neighbour
shapes for stair steps, the dot and cross toggle by a player who may build (with its conductor
updates), survival on a sturdy top or a hopper, the default evaluator (block signal with wires
muted, wire signal, the flag-2 write, then the seven six-neighbour updates in `HashSet` order),
`onPlace` and removal with the corner checks.

### Simple components (D27)

Redstone torches (2-tick flips guarded by `will_tick_this_tick`; the burnout list in
`context.redstone`, pruned at 60 ticks, 8 turn-offs giving level event 1502 and a 160-tick
restart, not saved); levers; buttons (stone and polished blackstone 20 ticks, the others 30;
arrows are M10); the redstone block; lamps (on at once, off after 4 ticks); the eight copper
bulbs; note blocks (the instrument from the block below or a head above, use cycles the note,
attack and a rising edge play it, sound then block event, the pitch computed in double
precision and rounded once as Paper does, a head's `note_block_sound`); bells rung by a rising
edge and by a click on a ringing side; powered doors, trapdoors and fence gates, which also read
power when placed; Paper's trapdoor rule (a wire on top is removed with flags 3 and one redstone
popped before the trapdoor opens); the trapped chest's signal (the count clamped to 15, strong
only downwards); the hopper's `enabled` state (moving items is M9b); redstone ore lit by use or
attack and put out by its random tick.

### Diodes and observer (D28)

Repeaters (delays, `locked` from diodes at the sides through shape updates, priorities extremely
high, very high and high, pulse stretching, delay cycling by use); comparators (priorities high
and normal, compare and subtract, the input through a conductor, `OutputSignal` kept in the
block entity's NBT with no live state, the unconditional second front update, the mode click's
sound to everyone but the user); observers (detection by shape updates from the observed side,
the 2-tick pulse, vanilla's rules for observers that arrive powered or are removed while
powered).

### Dispensers, droppers and the crafter (D29)

- Triggered by a neighbour signal at the block or the block above: a rising edge schedules a
  tick in 4 and sets `triggered` (flags 2); a falling edge clears it. The tick picks a slot by
  reservoir sampling with the level random; with none, level event 1001.
- Behaviours: an item without a behaviour drops one item with vanilla's spread, then level
  events 1000 and 2000; buckets go through `bucket::empty_contents` and `bucket::pickup`;
  shulker boxes are placed; honeycomb waxes copper, glass bottles fill from water or a full
  beehive, glowstone charges a respawn anchor, shears harvest a full beehive, as in vanilla.
  Everything that would spawn or equip an entity (projectiles, spawn eggs, armour stands, TNT,
  boats and minecarts where they would be placed, mob buckets, equipment on mobs, golems and
  withers) takes vanilla's path for "no entity found" or does nothing; bone meal and flint and
  steel do nothing until M9b.
- Droppers insert one item into the container in front through `container::insert` (hopper
  insertion rules: the slots exposed on the face, the face test, merging, shulker boxes refusing
  shulker boxes) for the M9 containers: chests of every kind, barrels, shulker boxes,
  dispensers, droppers, hoppers and crafters. Every other block counts as no container until
  M9b and gets the item dropped; a receiving hopper's cooldown is left alone.
- The crafter: its 3×3 menu with disabled slots (`container_slot_state_changed`), the trigger
  without quasi-connectivity, crafting with M7's recipe manager, the result and remainders into
  the container in front or dropped, level events 1049, 1050 and 2010, the `crafting` animation
  through its ticker (6 ticks), the keys `crafting_ticks_remaining`, `triggered`,
  `disabled_slots` and `Items`. Its result preview is sent as its own slot update (a known
  difference).

### Order oracle (D30, amended after S1)

- The neighbour updater gets a listener that reports, at the top of each step of its outer loop,
  every position of the entry about to run, again each time an entry resumes after a nested
  layer: a six-neighbour entry its targets in west, east, down, up, north, south order (in full
  when it resumes), a shape update the position being updated. Each reported position becomes a
  `debug/event` (`neighbor_updates`, one per position, no bundles) to the effective subscribers
  tracking the chunk, through the outbox in order.
- A player's `debug_subscription_request` replaces their set; it is effective only while the
  player is an operator (a deop stops it, a re-op resumes it without a new request; an empty
  request cancels). As in Paper, a subscription takes effect from the end of the third tick after
  the request, frozen steps included. Cascades of packet handlers (a lever click) are traced and
  sent at once, before the click sound. Other subscriptions are accepted and ignored.
- The in-process order tests read the same listener, and the suites compare Paper's and Plank's
  streams exactly.

### Edge of the loaded area (D31)

Redstone and pistons reading a chunk that is not loaded see air; fluids skip it (D18). Paper
loads such chunks synchronously; this is a known difference.

### Pistons (D32, amended after S3 and S4)

- Quasi-connected power; the extend check from `neighborChanged`, `setPlacedBy` and `onPlace`;
  block events 0, 1 and 2 with the moving-arm and `handling_tick` rules; `trigger_event` with
  Paper's facing check (an event whose data facing is not the piston's current facing does
  nothing and sends nothing).
- The structure resolver: the push limit 12, push reactions from the data, hardness −1, extended
  pistons, block entities never move, slime and honey branching with collision reordering,
  slime and honey not sticking to each other, Paper's world-border check one block further.
- The move in vanilla's sequence with Paper's change, confirmed against the official server jar
  (S3, S4): each pushed state is re-read when its moving piston is created, and each moved
  block's old position is set to air at once with flags that send it, so those positions reach
  clients at T + 1. Vacated positions in `java_hash` map order. Tick T sends the piston sound,
  then the `block_event`; the broadcast after it sends the base on extension and every position
  a moved block left, in its state at broadcast time; blocks land in T + 2's block-entity phase
  and reach clients in the next broadcast.
- The moving piston is live state in the store (moved state, direction, extending, source,
  progress, previous progress, last-ticked game time) with write-through of `blockState`,
  `facing`, `progress`, `extending` and `source`, and a ticker: +0.5 per tick, landing on the
  third tick through the neighbour shapes (waterlogging cleared, flags 67 and a self neighbour
  update, or destroyed when the shape is air), the final tick when cut short.
- The piston head's survival and the removal of a fitting base; Paper's non-sticky retraction
  removes the head only when it is exactly a default head of this facing. Sounds use the level
  random. Entities are neither pushed nor dragged (M10).

### Probe extension (D33)

The data probe ([ADR 0013](0013-data-probe.md)) records per state the legacy `solid` (which
replaces M7's shape approximation for every user), `conductor` (shulker boxes marked dynamic),
`signal_source` and `analog_output`, and per block `liquid`; `plank-data` exposes `fast_lava`
and `water_evaporates` per dimension type. Button timings and note-block instruments are hand
tables. No new shape data was needed.

### Module layout (D34)

```
plank-world  scheduled_ticks.rs (TickList), chunk.rs (section random-tick lists), block_flags.rs (RANDOM_TICKS)
plank-game   world/{mod.rs (BlockWorld, WorldContext), ticks/{mod,level}.rs, block_events.rs,
               be_tickers.rs, random_ticks.rs, precipitation.rs, level.rs (phase driver), random.rs,
               updater.rs, memory.rs}
             blocks/{mod.rs (hooks), reactor.rs, families.rs, families/{ticked,water_plants}.rs}
             block_entity/ (live store)              container/ (+ insert.rs, openers.rs)
             fluids/{mod,state,wall,hold,flow,lava,block,bubble,sponge}.rs
             redstone/{mod,signal,analog,wire,torch,lever,button,lamp,bulb,note,bell,openable,
               trapped,ore,hopper,diode,repeater,comparator,observer,dispenser,crafter,interact}.rs
             piston/{mod,base,resolver,moving,head}.rs
             interaction/{bucket,clip}.rs            util/java_hash.rs        menu/crafter.rs
plank-app    game/{level_tick.rs, debug.rs, chunks/ticking.rs}, block_world.rs, broadcast.rs,
               containers.rs, interaction/use_item.rs
```

### Behaviour hooks (D35)

`BlockBehaviour` gains, with vanilla's base behaviour as defaults: `tick`, `random_tick`,
`fluid_tick`, `trigger_event` (false), `handle_precipitation`, `set_placed_by`, `attack`,
`is_signal_source`, `signal`, `direct_signal`, `has_analog_output`, `analog_output` (with a
mutable world: it may decode a container), `is_conductor` (the probe's flag) and
`wire_connects`. Existing hooks keep their meaning: `on_place` runs on every state change,
`neighbor_changed` gets bodies, and `affect_neighbors_after_removal` and
`update_indirect_neighbour_shapes` serve wire, torches, diodes, levers, buttons and observers.

### Reaction table and family routing (D36)

`blocks::reactor::Reactor`, keyed by block and built from the probe's class and name like the
family table, is orthogonal to `Family`: liquids, bubble columns, sponges, water plants, every
redstone component, pistons, heads and moving pistons, the blocks M7 already ticks (leaves,
stalks, chorus, tilled blocks, scaffolding, falling blocks) and the analog-output blocks.
`FamiliesBehaviour` implements every hook as a match on the reaction calling the owning
module. The M9 classes that also need placement got `Family` variants routed to the same
modules. `DEFERRED` is tagged by milestone: `M9b` (rails, the daylight detector, growing plants,
fire), `M10` (detector rails, big dripleaf), `M11` (sculk).

### Seam additions (D37)

`WorldContext` gains the block and fluid tick runners, the block-event queue, the tickers, the
live block-entity store, the three random sources, `handling_tick`, the rules and environment
snapshots and the redstone state (`wires_muted`, torch burnout). `BlockWorld` gains
`context_ref`, `chunk_at` (random-tick lists), `is_block_ticking`, `container_viewers` and a
provided `state_if_loaded`; the raw block-entity mutators carry the store's invalidation
contract.

## Consequences

- One source of truth for block-entity state: menus, comparators, droppers, dispensers, pistons
  and saves can never disagree, and Paper reads current contents from any save. M9b adds its
  furnaces, campfires, brewing stands and hoppers as new live variants with their own keys.
- Redstone and pistons are compared with Paper update by update (`neighbor_updates` streams),
  not only by end state, so an order mistake fails the step where it happens.
- Plank carries a Java hash-order emulation; any future vanilla code whose order depends on a
  hash set or map of positions uses it instead of a new approximation.
- What needs entities (pushing, dragging, spawning from dispensers, entity-driven power, mob
  buckets) is deliberately inert until M10 and M11, and is listed in the known differences;
  those milestones fill the hooks without changing the callers.
- Paper's changes to vanilla (pistons, sponge, trapdoor, delayed close) are followed where a
  client can see them, which keeps the differential suites free of pins for them.
- The only fluid-tick exception on disk is D23's random delay, so the world lab compares whole
  saved tick lists exactly.
