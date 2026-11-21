# ADR 0019: Growth, fire and ticking block entities

- Status: Accepted (2026-11-21)
- Amends: [ADR 0017](0017-scheduled-ticks-and-tick-phases.md) (a per-tick environment snapshot
  after the weather step; more ticking kinds and their order at load) and
  [ADR 0018](0018-fluids-redstone-and-live-block-entities.md) (new live kinds; ticks that only
  change timers write through without marking the chunk unsaved; comparators read furnaces and
  brewing stands from the store; `DEFERRED` keeps only M10 and M11 blocks)

## Context

M9 built the level tick ([ADR 0017](0017-scheduled-ticks-and-tick-phases.md)) and the blocks it
drives first ([ADR 0018](0018-fluids-redstone-and-live-block-entities.md)). M9b adds what grows,
decays and burns and the block entities that tick (design D1): crops and the other plants, grass,
mycelium and nylium, leaf decay, fire and lava ignition, ice and snow with precipitation,
furnaces, smokers, blast furnaces, campfires, brewing stands, hoppers moving items with the
composter, the daylight detector and rails; and the blocks M9 left over (coral, budding
amethyst, copper weathering, pointed dripstone and sulfur spikes, bone meal, jukeboxes, end
gateways, the shulker lid ticker, lecterns, shelves). Trees and other world-generation features
wait for M12, falling blocks and everything that needs entities for M10 and M11. Paper with its
default configuration stays the oracle (D2): Paper's and Spigot's settings are named constants at
their defaults. Four things shape the design:

- **Growth is random on both servers.** Random ticks draw from Moonrise's `SimpleRandom`;
  scheduled ticks, placement and loot from the level random. Both are seeded at startup and
  differ between Paper and Plank, and between two runs of Paper.
- **The rules read the world through new facts.** Light (raw, darkened, max-local), the sky
  darkening and sun angle along the day, rain and thunder levels, the biome's temperature with
  vanilla's noise and fuzzy biome zoom, the dimension's `infiniburn` tag, the difficulty, and
  where players stand (fire spreads only near them).
- **Block entities tick without telling the chunk.** Vanilla marks a chunk unsaved only through
  `setChanged`; a furnace's timers, a hopper's cooldown or a jukebox's song counter change every
  tick without it. M9's store marked every committed change unsaved, which would re-save chunks
  Paper leaves alone (the lesson of M9's tick-dirty fix).
- **Paper differs from vanilla where a client can see it**: hopper cooldowns and pulls
  (`cooldown-when-full`, spike S1), the fire tick delay (S6), rail connections (S8), cooking
  speed and campfire flags (S2, S3), growth chances written in Paper's form (S5).

## Decision

### Randomness and comparison modes (design D3, amended after S5 and S6)

- Growth, spread, decay and fire keep drawing from unseeded randoms; no seeding hook is added to
  make Paper and Plank agree.
- The suites compare in three modes: **exact** for what does not depend on a random (fixed-delay
  ticks, survival, block entities, hoppers, rails, the daylight detector, deterministic bone-meal
  paths, invisible writes sending nothing); **converged** for a region's saved states after
  saturation at a high `random_tick_speed` or after a fire burnt out, exact where the end state
  is deterministic and by invariant where it is not; **statistical** for rates, each server
  against the analytic expectation (Plank in process, seeded, within 5σ; Paper with K = 256
  blocks per field, speed 1024, one `tick step 20`, within 4σ, run twice), and for fire, which
  has no closed form, the two servers' burnt fractions over repeated runs (five 9 × 9 × 3 wool
  boxes with the whole top lit, at 100, 200 and 400 steps).
- Saved tick lists and the world lab excuse only the delays of random-delay ticks, and only
  inside their windows: fire 30–39, coral 60–99, frosted ice 60–120 and 20–40, eyeblossom
  cascades.
- Paper's rewritten expressions are drawn as Paper draws them where the default outcome is
  unchanged: a growth roll is one `next_float() < modifier / (100 · N)`, and the tick-rate gates
  that are always true at their default are left out.

### Tick snapshot (D4, confirmed by S6 and S9)

- `WorldContext.environment` grows from M9's two fluid flags to the facts the rules read: sky
  light, the `infiniburn` tag, fast lava, water evaporation, the sky darkening, the sun angle,
  the eyeblossom window (open, closed or neither), the turtle hatch chance, raining,
  thundering, the rain level, the thunder level (times the rain level), the difficulty, the sea
  level and the hashed seed of the biome zoom. `Rules` gains `fire_spread_radius_around_player`
  (128), `max_snow_accumulation_height` (1) and `spread_vines` (true).
- Rules and dimension facts refresh with every level view, as in M9. The time and weather part
  is computed once per tick after the clocks and the weather (step 4b), on frozen ticks too, so
  every phase of a tick sees one value: a block entity's update in tick T reads tick T's clock
  and weather levels (S9).
- `BlockWorld::players()` lists each player's entity id, feet position and spectator flag.
  `world::can_spread_fire_around`: radius −1 always, 0 never, otherwise some non-spectator
  player strictly within the radius, measured in three dimensions from the player's feet to the
  block's corner (S6: 127.9 in, 128.1 out). Spectators never count, though their tickets keep
  chunks ticking.

### Light reads (D5)

`world::light` reads the light M8 stores per chunk as Paper's engine answers it in every nibble
state: sky light 15 above the top light section and in chunks that are not loaded, 0 without sky
light; block light 0 where nothing is stored. On top: `raw_brightness(pos, darken)` = max(sky −
darken, block), `max_local_raw_brightness` (darken from the snapshot; 15 at the world's edge)
and `effective_sky_brightness` = max(sky − darken, 0). Light lags block changes by one light
pass (Plank lights at 6d, Paper asynchronously), so reads see the last pass and suites let one
step pass after building.

### Environment attributes and sky darkening (D6, amended after S9)

- `environment::attributes` evaluates, from the registry data and the dimension types, only the
  attributes the rules read: the sky light level, the sun angle, the eyeblossom window, the
  turtle hatch chance, the increased fire burnout (the only one of these a biome sets), fast lava
  and water evaporation. Layers in vanilla's order: the attribute's default, the dimension's
  constants, the biome, the dimension's timelines at their clocks' ticks (keyframes with periodic
  wrap, linear, constant and cubic Bézier easing, the track's modifier), then the weather.
- The weather layer weights thunder by `thunder × rain` and rain by `rain − thunder × rain`;
  each step (rain first, skipped at weight 0) moves the level toward a blend with 4.0 (alpha
  0.3125 for rain, 0.52734375 for thunder), all in `f32`; the sky darkening is `(int)(15 −
  level)`. S9's 624 sweep readings and 210 ramp ticks match: clear 0 by day and 11 by night,
  noon 3 under full rain and 5 under full thunder, the 0 → 1 edge at clock 12031.
- The application's timeline handling keeps its markers; the domain parses the tracks.

### Biome climate, temperature and lookup (D7)

- `environment::climate` decodes each biome's temperature, downfall, precipitation and
  temperature modifier from the registry. Temperature: the base, the frozen modifier (two
  simplex stacks), then the height adjustment above sea level + 17 (a third), with rain warm
  enough at 0.15. Sea level comes from the generator (flat −63, noise 63).
- Simplex noise and vanilla's seeding of it are ported into `environment::noise`, where world
  generation (M12) will reuse them. The block's biome is the noise biome of its quart cell
  through vanilla's fuzzy zoom with the hashed seed (`environment::biome_zoom`; the hashed seed
  moved from the application into the domain). Vanilla's per-biome temperature cache changes no
  result and is left out.
- Pinned by the climate cases the server jar printed (D36) and end to end by S7's freezing
  patterns and the world lab's `frozen-border` scenario.

### Weather at a position (D8)

`world::weather::precipitation_at(pos)`: none unless raining, unless the sky light at `pos` is
15, or when the column's `MOTION_BLOCKING` height is above `pos`; otherwise the biome's kind at
`pos` (none without precipitation, snow when cold enough, else rain). `should_freeze` (block
light below 10, a water source not surrounded by water on its four sides) and `should_snow` (air
or snow where a snow layer survives) follow vanilla's biome rules.

### Unloaded neighbours (D9)

The reads Paper limits to loaded chunks, grass and mycelium spreading and the farmland water
search, skip unloaded positions (and spreading does nothing when its own chunk is not loaded);
every other read follows M9's rule (air; a known difference).

### Live store: new kinds and the dirty rule (D23, amended after S1–S4)

- `LiveState` gains `Furnace` (contents and timers, for furnaces, smokers and blast furnaces),
  `Brewing`, `Campfire`, `Hopper`, `Jukebox` and `Lectern`. Keys and types are Paper's: furnace
  timers Int, `speed_multiplier` Float, `Paper.CookSpeedMultiplier` Double, `RecipesUsed`;
  brewing counts Int; campfire `CookingTimes` and `CookingTotalTimes` IntArray(4) and
  `Paper.StopCooking` ByteArray(4), always written; hopper `TransferCooldown` Int, −1 at
  placement. Every saved block entity carries `components: {}`, as Paper writes it; update tags
  still strip it.
- **The dirty rule.** Tickers run inside `with_live_ticking`. A tick that counted a
  `setChanged` (in the slots, or through `BlockEntityStore::set_changed` for kinds without
  slots, such as jukeboxes and lecterns) commits as in M9: write-through, the chunk marked
  unsaved, the comparator notifications replayed. A tick that only changed the entry writes the
  kind's keys through with `BlockWorld::block_entity_quiet_mut`, which neither drops the live
  entry nor marks the chunk unsaved; such values reach disk with the next save the chunk makes
  for another reason. S2 confirmed that Paper does not save a chunk again for a furnace's timer
  ticks. Brewing stands call `setChanged` on every brewing tick and campfires on every tick they
  hold food or progress, so those commit every tick. The furnace and the hopper replicate these
  steps where an update must read the live entry in the middle of the tick.
- **Kind-aware lending.** Whoever writes a furnace slot (a menu, a hopper, a dropper) applies
  the slot-0 rule (a different input resets the cooking timer, recomputes the total with the
  block entity's current speed and counts a `setChanged`); brewing stands apply their slot
  rules. The store lends a kind-aware storage for these kinds instead of raw contents.

### Ticker list and order at load (D24, amended after S1b)

- Ticking kinds: moving pistons and crafters (M9); furnaces, smokers, blast furnaces, brewing
  stands, campfires and soul campfires (one ticker whether lit or not, since vanilla's rebinding
  keeps the list position), hoppers, daylight detectors (only where the dimension has sky
  light), jukeboxes (only while they hold a record), end gateways and shulker boxes.
- `be_tickers::ticks(kind, state, environment)` is the predicate, and a state change that keeps
  the block entity asks it again from `set_block`, as vanilla's `updateBlockEntityTicker` does.
- A reloaded chunk's tickers follow the iteration order of the chunk's block-entity map in
  Paper, a fastutil open hash map filled in the saved list's order (slot from the mixed position
  hash, linear probing, a table of 32 that doubles past its fill limit, iterated from the last
  slot down), not Java `HashMap` order. `add_chunk` rebuilds the list Paper would have saved from
  the positions and walks that map, which reproduces S1b exactly; for chunks Plank saved in
  (y, z, x) order only colliding positions can differ. Placed block entities append.

### Containers for hoppers, droppers and comparators (D25)

`container::faces` holds each kind's exposed slots per face and its place and take rules;
`container::insert` finds a receiver (`receiver_at`) and a source (`source_at`). Besides M9's
containers: furnaces, smokers and blast furnaces (up → input; down → result, and fuel giving up
only buckets; sides → fuel), brewing stands (up → reagent; down → every slot but fuel; sides →
bottles and fuel, with their rules) and the composter (input through the top below level 7, bone
meal through the bottom at level 8). Chiseled bookshelves, decorated pots, lecterns, jukeboxes,
shelves and container entities are no container (known differences). Droppers and crafters
reach the same set. Comparators read furnaces, brewing stands, jukeboxes and lecterns from the
store; the NBT-reading analog kind for furnaces and brewing stands is gone.

### Probe extension and climate cases (D36)

The data probe ([ADR 0013](0013-data-probe.md)) records per state the fire block's ignite and
burn odds (0 when waterlogged) and whether lava ignites it, and per block the next weathering
stage. `xtask/probe/ClimateCases.java`, Plank's own program that calls the server jar like the
probe and `JavaHashCases.java`, prints simplex samples for the three seeds, height-adjusted
temperatures and precipitation for chosen biomes at sea levels 63 and −63, frozen-modifier
grids and fuzzy-zoom choices at three seeds; only its output is committed
(`tests/fixtures/26.3/m9b/climate_cases.txt`). Extraction adds the data pack's context int and
float providers and the predicates they name as `data/26.3/context_providers.json`.

### Context providers (D37)

`plank_game::providers` evaluates the provider types 26.3 uses: constants, references by id,
integer division, conditionals (a predicate reference or inline), number dispatchers, weighted
lists, and the `match_block` predicate (one block or a list, optional state properties); integer
results truncate as vanilla's do. The context is a block state and a random. Loading fails on an
unknown type, and a test evaluates every provider in the file. Furnace fuel times and speeds,
compost chances and brewing fuel come from them.

### Module layout (D38)

```
plank-game  world/{light,weather}.rs (+ be_tickers.rs, precipitation.rs)
            environment/{mod,attributes,timeline,climate,noise,biome_zoom}.rs     providers.rs
            growth/{mod,crops,farmland,berries,stalks,bamboo,growing,vines,chorus,mushroom,sapling,
              eggs,eyeblossom,spread,leaves,ice,precipitation}.rs
            fire/{mod,tick,place,portal,starter}.rs   (+ fluids/lava.rs random_tick)
            rail/{mod,state,powered}.rs               redstone/daylight.rs
            block_entity/{furnace,brewing,campfire,hopper,jukebox,lectern,gateway,shulker}.rs
            container/{faces,insert}.rs               menu/{furnace,brewing,lectern}.rs
            recipe/{cooking,brewing}.rs
            blocks/{composter,cauldron,coral,amethyst,weathering,dripstone,shelf}.rs
            blocks/families/{growth_plants,dripstone,coral}.rs
            interaction/bone_meal.rs
plank-app   game/environment.rs (per-tick snapshot), world_state/{timelines,weather}.rs,
              block_world.rs (players, snapshot), containers.rs, interaction/use_item_on.rs,
              broadcast.rs (particles)
plank-data  providers.rs, physics.rs fields, generated tables
```

### Hooks, reactor, families and use dispatch (D39)

- A new hook `player_will_destroy(world, state, pos, player)`, called where M7's digging already
  runs the doors' and beds' (fire's level event 1009 when broken, without 2001).
- `Reactor` gains a variant per new reacting class (crops, stems and attached stems, nether
  wart, sweet berries, cocoa, bamboo and its sapling, growing heads and bodies per kind, vines,
  mushrooms, saplings, propagules, eyeblossoms and potted eyeblossoms, the four egg-like blocks,
  spreading snowy blocks, nylium, ice, snow layers, frosted ice, fire, soul fire, the nether
  portal, coral per kind, budding amethyst, weathering blocks, speleothems, cauldrons per kind,
  the composter, furnaces, brewing stands, campfires, the daylight detector, rails per kind,
  jukeboxes, lecterns, shelves, end gateways); leaves, stalks, chorus, tilled blocks and hoppers
  get their M9b bodies. `FamiliesBehaviour` routes every hook to the owning module.
- The deferred classes get `Family` variants routed to their owners; `DEFERRED` keeps only big
  dripleaf and its stem and detector rails (M10) and sculk sensors, shriekers and potent sulfur
  (M11).
- Use dispatch in vanilla's order (the block's `useItemOn`, then `useWithoutItem`, then the
  item's `useOn`): campfire food, composter items, jukebox discs, lectern books, TNT with flint
  and steel or a fire charge; the daylight detector, sweet berry and cave vine harvests, the full
  composter, the lectern menu, jukebox eject, shelf swaps; bone meal, flint and steel, fire
  charges.

### Seam additions (D40)

The `Environment` and `Rules` fields (D4); `BlockWorld::players()`; the quiet mutator
`BlockWorld::block_entity_quiet_mut` in both implementations (D23); `world::light` and
`world::weather` (D5, D8); `be_tickers::ticks` and the keep-block-entity re-check in `set_block`
(D24); `WorldEvent::Particles` (the trail particle) with the application's sender, which sends
`level_particles` to players within 32 blocks (512 with the override flag), as
`ServerLevel.sendParticles` does; and `MemoryWorld` helpers (block and sky light setters, a sky
fill, players, the environment, a biome fill, the sea level) so that every domain rule tests
light, weather and the fire gate in process. `MemoryWorld`'s default biome has no precipitation:
tests that need rain or snow fill a biome.

### Phases and application duties (D41)

The phases stay M9's: random ticks and precipitation at 5c, tickers at 6b′, menus at 6b. The
environment refresh sits at 4b, after the clocks and the weather. Item spawns, level events,
sounds and particles go through the existing drains; block entity data for campfires, jukeboxes,
lecterns and shelves rides the broadcast of changed positions, and a broadcast sends each
changed block in its state at broadcast time, as Paper does (S5). Menu data slots (furnace and
brewing timers, the lectern's page) are refreshed from the store before each click and each
broadcast, so a ticker's change in tick N reaches the viewer in tick N + 1's 6b.

## Consequences

- Everything that grows, decays or burns runs on the same seams as M9's ticks, and every rule
  can be stepped in process with a scripted or seeded random; only the comparison with Paper
  changes mode, never the rule.
- Saves stay faithful to Paper's: chunks are re-saved when vanilla would mark them, and saved
  timers are as stale as Paper's until the next real change, so saves cross-load and compare.
  The M9 rows where Plank writes more often on purpose (comparator output, moving pistons) stay
  known differences.
- The climate port (noise, zoom, temperature) is shared with world generation in M12, and the
  context providers serve any later data-driven value of the same shape.
- Saplings, mob eggs and TNT stop at the step that needs features or entities without losing
  anything from saves; M10, M11 and M12 fill those steps without changing the callers.
- The live store now holds every block entity that ticks with slots or timers, so menus,
  hoppers, droppers, comparators and saves read one state; any new ticking kind adds a variant
  and follows the dirty rule.
