# ADR 0029: Deterministic lockstep differential

- Status: Proposed (experimental; phase 0 and phase 1 done: the pasture matches Paper for 1200 ticks)
- Builds on: [ADR 0023](0023-mobs-ai-and-pathfinding.md) (the three randoms, the seeded
  Paper of spike X1, `differential_mobs::seeded_lockstep`), [ADR 0027](0027-passive-mobs-pets-mounts-and-vehicles.md)
  and the world lab (`crates/plank-worldlab`).

## Context

Paper and Plank are compared today in two ways. The Docker suites replay short scripts and
compare packets and saved data; they work where nothing is random (`differential_vehicles::cart_loop`).
The world lab runs a scenario ten times per server and compares distributions (Kolmogorov-Smirnov,
heat maps, census counts). A lab takes about an hour and answers only "same distribution" or
"different distribution": when it says different, nobody knows which tick, which entity or which
field broke first, and a small divergence (one extra draw in one goal) is invisible in the
aggregate.

Paper seeds every random source from the clock or the OS, so two Paper runs never agree. Spike
X1 (M11a) showed this can be undone: a test-only plugin reseeds `Entity.SHARED_RANDOM` and the
level random, and then a frozen, stepped Paper and `plank-game`'s in-memory replay agree
for a cow and a zombie over 190 ticks. That proof is narrow (two mobs, one level, no brain,
state read back through `/data get` over RCON, one command per field per tick) and it was never
turned into a tool.

This ADR designs the tool: **a deterministic lockstep differential**. Both servers run a scenario
under the same seeding rules, dump the same per-tick state in the same format, and a harness
reports the first divergence as `tick, entity, field`, with a window of ticks around it. It
takes minutes, not an hour, and it points at a cause.

## Decision

### Parts

1. **A reference-side plugin** (`docker/paper/seed-plugin`, GPLv3 like Paper, built in a JDK 25
   container by `build.sh`, never on a developer machine). It (a) makes the random sources that
   matter deterministic and (b) writes a dump per game tick to a file the harness copies out.
   The spike adds `/lockstep begin <seed> <ticks> <name>` and a `ServerTickEndEvent` listener to
   the existing seeding plugin.
2. **A Plank test mode**: the level's randoms are seeded from a configured value instead of
   `now_ms()` (two call sites: `BlockChanges::new` in `game/levels.rs` and in `game/mod.rs`) in
   Paper's order, and a dumper writes the same records. The in-memory replay
   (`MemoryWorld::seed_randoms` + `step`) is the quick path for phase 1; the real server in test
   mode is the end state.
3. **A harness** (in `plank-worldlab`, which already owns scenarios, the Paper runtime and the
   report writer): starts the two servers, drives the scenario, collects the dumps, diffs them
   and prints the report. The spike's diff (`crates/plank-testkit/tests/paper_lockstep_spike.rs`)
   is the prototype of the diff and of the report.

### Two ways to advance the game

* **Sprint, compare offline.** Both servers run the whole scenario at their own pace (Plank
  with its tick driver, Paper at 20 TPS or with `/tick sprint`), each writes its dump to a file,
  and the harness diffs the files afterwards. No cooperation at the tick boundary is needed
  once both sides are deterministic. This is the default.
* **Lockstep with `/tick freeze` and `/tick step`.** Useful for a debugger-style session
  (stop at the divergence tick and inspect), not needed otherwise. The measured limits of
  freezing are listed under risks: the loop counter that Paper's activation range and trackers
  read keeps running at wall-clock pace while the world is frozen, so a frozen run can differ from
  a free one on code that reads it (X0 finding 1). Chunk loading and packet handling continue
  while frozen, so everything the scenario needs must be loaded before it begins.

The dump is keyed by game time, not by wall-clock or loop counter, so both modes produce
comparable files; the plugin records the offset between the two clocks in the dump header.

### Seeding rules (the contract of both sides)

For a scenario seed `S`:

| Source | Paper | Plank |
|---|---|---|
| Entity random `E` (constructors: UUID first, then body yaw, species timers; every goal) | `Entity.SHARED_RANDOM := seed S` (one source shared by all levels) | `WorldContext::entity_random := JavaRandom(S)` (one per level) |
| Level random `L` (`finalizeSpawn`, block ticks, sound pitch, dispensers) | `ServerLevel.getRandom().setSeed(S)` for every level | `WorldContext::random := LegacyRandom(S)` |
| Random-tick random, position LCG | `simpleRandom` (Moonrise) reseeded by reflection | `tick_random`, `position_lcg` |
| Brain shuffle randoms | one `ShufflingList.random` per list, reseeded by reflection after the entity exists, from `(S, entity label, list index)` | `shuffle_random` today (one per level): needs one per list |
| Sound seed generator | `Level.soundSeedGenerator` reseeded (packets only) | the application's sound seed source |
| Loot sequences | derived from the world seed already | `loot_sequences` (world seed) |

A scenario never lets anything create entities from outside the ticking thread while it runs:
every chunk the scenario touches is loaded and force-loaded before the first record, and
players are absent (or scripted identically).

### Dump format

One text file per run, one record per game tick, so that it can be diffed with ordinary tools
and parsed by a few lines of Rust:

```
# lockstep pasture seed=20261212 ticks=1200 reseeded: ...
t17 #streams E=<hex 48-bit state> L=<hex 48-bit state> n=<entities>
t17 E3 cow uuid=.. pos=x,y,z mot=x,y,z yaw=.. pitch=.. ground=.. head=.. hp=.. age=.. love=..
```

Labels `E<n>` are assigned in spawn order and then in entity id order for entities that appear
later (babies, eggs, orbs), so ids and UUID values never have to agree between servers, only
the order of creation. Numbers are Java's shortest round-trip text and are compared as `f64`
bits. The `#streams` line is the debugging device: the states of the random sources after each
tick expose an extra or missing draw at once, even when no entity has moved yet. Later phases
add fields (goal and brain state names, memories, inventory, equipment, effects, block
changes as a per-tick list) in the same `key=value` form; unknown keys are ignored by the
diff, so the two sides can grow independently.

### The report

The first divergence, as `t<tick> <label> field <key>: <left> vs <right>`; then (phase 1) the
window of records around it for the entity, the stream states and the entities of the same
type, and the set of draws since the last equal stream state if the plugin's counting mode is
on (spike X1's `Counting` source attributes every draw to its caller).

## Randomness inventory

### Paper (and vanilla) side: where entities and levels draw randomness

Read from the vendored vanilla sources and Paper's patches (behaviour described, no code copied):

| Source | Where | Seedable at runtime? |
|---|---|---|
| `Entity.random` | vanilla `RandomSource.create()` per entity; Paper replaces it with the static `Entity.SHARED_RANDOM`, one source for every entity of every level (a `ThreadUnsafeRandom` subclass that ignores `setSeed` after its first call) | Yes: public static, non-final; the lock flag is cleared by reflection (done by the spike plugin; X1 proved it) |
| Entity UUID | `Mth.createInsecureUUID(this.random)`: two `nextLong` from the entity random at construction | Follows from `E` |
| `Level.random` | `ThreadUnsafeRandom` per level, Paper's replacement of `RandomSource.create()` | Yes, `setSeed` through `getRandom()` |
| `Level.soundSeedGenerator` | `RandomSource.createThreadSafe()`, private final | Reflection (packets only) |
| Moonrise `simpleRandom` (random ticks) and `shuffleRandom` (chunk tick order) | private final fields of `ServerLevel` and the chunk source | Reflection |
| `ShufflingList.random` | one `RandomSource.create()` per list (brain `RunOne`, gates); three classes use them | Reflection over each brain after the mob exists, or a constructor hook (bytecode) if reflection proves too slow |
| `Collections.shuffle(list)` without a source | `InsideBrownianWalk`, `LongJumpToRandomPos`: the JVM's own static source | Not seedable without bytecode patching: avoid those mobs in early scenarios, or accept a statistical comparison |
| `Raid.random`, `WanderingTraderSpawner.random`, `FishingHook.syncronizedRandom`, `MinecraftServer.random`, enchanting table | one `RandomSource.create()` each | Reflection on the instance, per feature when a scenario needs it |
| Loot tables | random sequences derived from the world seed | Already deterministic |
| Chunk generation | `WorldgenRandom` seeded from the world seed and chunk position; creatures spawned at generation draw their entity random on a worker thread | Not controllable: load and generate everything before the scenario starts |
| `UUID.randomUUID`, `Math.random`, `ThreadLocalRandom` | login challenges, the connection throttle simulation, Paper's duplicate-UUID repair, the spawn finder | Outside entity simulation; irrelevant while no player logs in |

Replacing a random with reflection is enough for everything that matters to a mob scenario.
No mixin or bytecode patching is needed for phase 1 and 2; the two exceptions (the static
`Collections.shuffle` stand-in and any private final random that reflection cannot reach) are
the only candidates for a Java agent, and only if a scenario needs them.

### Plank side: mismatches that stop equal seeds from giving equal streams

Each item is either a parity bug or a known structural difference
([known-differences](../known-differences.md)); fixing the first kind is part of phase 2.

1. **One `E` per level, Paper has one for all.** `WorldContext::entity_random` is per level;
   `SHARED_RANDOM` is global. Single-level scenarios are unaffected; nether and end scenarios
   desynchronise at the first draw in a second level. Fix: one shared source behind the levels,
   or a test mode that interleaves per level in Paper's order.
2. **`nextDouble` precision (fixed).** Paper's entity and level randoms compute `nextDouble` as
   `(long) * 1.110223E-16F`: a float multiplication, so the value has float precision
   (vanilla's `BitRandomSource` default is the same). Plank's randoms multiplied by the exact
   `2^-53`. `JavaRandom` and `LegacyRandom` have a `float_double` mode (`with_float_double`), and
   the level's `random` and `entity_random` (`WorldContext`) always use
   it. World generation is untouched: `plank-worldgen` keeps its own `LegacyRandom` instances
   with the exact form, so no worldgen output or fixture changes. World generation therefore
   follows the official jar's double form rather than Paper's float form; see the
   "Biome climate sampling" row in [known differences](../known-differences.md). The known-differences rows
   "Shared entity random precision" and "Phantom spawn bonus precision" are removed, and the
   oracle tests' rounding workarounds (mobdata zombie conversion, phantom and pillager spawn
   bonus) are gone because Plank now produces Paper's doubles directly.
3. **Brain shuffles.** Paper has one source per `ShufflingList`; Plank draws every shuffle from
   `shuffle_random`, one per level ("Piglin idle trace", "Brain internals"). Brain mobs
   (villagers, piglins, axolotls, armadillos, ...) cannot be lockstepped until each list has its
   own random seeded from `(S, label, index)` on both sides. Goal-based mobs (cows, chickens,
   sheep, zombies, skeletons) are not affected: this is why the first scenario is a pasture.
4. **JVM `Collections.shuffle`.** Plank's `jvm_shuffle_random` stands in for the JVM's static
   source ("M11e BA"); Paper cannot seed it. Two behaviours depend on it: avoid them in lockstep
   scenarios.
5. **Unseeded start.** `BlockChanges::new(.., now_ms())` seeds `L`, `tick_random`,
   `position_lcg`, `E`, `shuffle_random` and `jvm_shuffle_random` from the clock through a seeder,
   so `E == L == S` (Paper's plugin rule) cannot be expressed. Phase 1: `MemoryWorld::seed_lockstep(seed,
   spawning_chunks)` sets `E`, `L` and `tick_random` directly from the scenario seed (the others
   are not drawn by goal-based scenarios).
6. **UUID draws.** ADR 0023 draws UUIDs from `E` (`insecure_uuid`) as Paper does; the
   known-differences row "Entity random" said UUIDs come from the operating system (fixed in
   phase 1). Every constructor path must be audited the same way (items, orbs, falling
   blocks, TNT, projectiles, summons): a missing or extra constructor draw is the most likely
   first divergence in every new scenario.
7. **Order of creation and of ticking.** Paper ticks entities in Moonrise's per-chunk lookup
   order; Plank in its entity store's tick list order (insertion order) and notifies trackers in
   id order. Equal for a scenario that spawns in a fixed order inside one chunk; scenarios that
   span chunks need the lookup order emulated (the store already has a brute-force model of
   Moonrise's query order).
8. **Clocks and activation range.** Paper's entity activation range reads the loop counter
   (`MinecraftServer.currentTick`), not game time, and with no player near, an entity older than
   200 ticks only ticks every 20th tick. That is the cause of the phase 0 free-versus-stepped
   difference at record 210. Plank implements the same activation range (M10 D7). The lockstep
   mode turns it off on both sides (the plugin sets every activation range of the world to 0
   before it spawns the scenario; `MemoryWorld::seed_lockstep` calls `ActivationState::disable`).
9. **Hash orders** (brain memories, attribute and effect maps, goal selector sets) are
   "Intentional" in the known differences. They matter to a bit-exact diff only where an order
   changes which random draws happen first (a shuffle over a hash-ordered list). Each such case
   becomes a documented exception or a fix.
10. **Chunk generation creatures.** Paper draws entity randoms on worker threads while generating,
    Plank writes only full chunks (R25). A lockstep run begins on pre-generated chunks with no
    pending generation, so neither side does it during the run.

## Feasibility: spike results (phase 0)

`paper_lockstep_spike::two_fresh_servers_same_seed`, run on an isolated VM with Docker (one
cold cargo build plus about 7 minutes for 7 throwaway Paper servers). Scenario: a 9 x 9 fenced
pasture with 6 cows (2 in love), 4 hens with staggered egg timers and 2 sheep, 1200 ticks, 15
entities at the end (breeding and egg laying created the extra ones), seeds applied by the
plugin: the entity random, the level random, `soundSeedGenerator`, Moonrise's `simpleRandom`
and `shuffleRandom` (all found by reflection; no mixin or bytecode patching).

| Comparison | Result |
|---|---|
| Fresh server A against fresh server B, same seed, free pace, 1201 records | **Identical**, every field of every entity and both stream states |
| A against a third server with seed + 1 | Differs at record 0 (the first UUID drawn from `E`): the comparison is not vacuous; 1200 of 1201 records differ from the first (the animals move) |
| Two stepped runs (`tick freeze`, then one `tick step 1205`), same seed | Identical to each other |
| Free run against stepped run, same seed | Differ first at record 210: entity `E1` (a cow) has horizontal motion in the free run and none in the stepped run. Reproducible (the same value in both stepped runs), so it is a systematic difference of the mode, not noise |

Verdict: the core claim holds. With the entity random, the level random and the three private
randoms reseeded, Paper is deterministic for a goal-driven mob scenario, across JVM starts, over
1200 ticks including breeding and egg laying. Stepping is deterministic by itself but not
equivalent to free running; the cause (candidates: a wall-clock or loop-counter dependency in
the mob path throttling, the early return of the loop while frozen) is not yet known. The
default is therefore free pace plus an offline diff, and the stepped mode stays an opt-in debugging aid until
the cause is found. Not yet shown (the spike did not try): brain mobs, several levels, and any
Plank-side run.

## Phase 1 results: the pasture matches for 1200 ticks

`paper_lockstep_spike::plank_matches_paper_pasture`: the same scenario (superflat floor, fence ring,
6 cows with 2 in love, 4 hens, 2 sheep) built in `plank-game`'s `MemoryWorld` after
`seed_lockstep`, stepped 1200 ticks and dumped in the plugin's format (positions, motion, yaws,
head and body yaw, health, navigation target, age, love, egg time, UUIDs and the two stream
states), diffed against one Paper run: **identical, every field of every entity, both streams,
1201 records** (breeding, a calf, egg laying and the eggs included).

The first divergences, in the order the diff showed them, and what each was:

| First divergence | Cause | Kind |
|---|---|---|
| `t1 #streams L` | Paper's `ServerChunkCache.tickChunks` shuffles its spawning chunks with `L` every tick even with spawning off (`n - 1` draws; 3 chunks here) | Plank side: `MemoryWorld` draws the same shuffle in lockstep mode (the chunk system has no such list) |
| `t7` cow E5 stroll | the test floor was one layer thick, so candidate positions inside the ground were rejected | test setup (superflat layers) |
| `t36` E4 `head` (1 float ulp) | `nextDouble` at float precision (item 2): the head turn angle `TAU * nextDouble` | opt-in float double in lockstep mode |
| `t55` E11 stroll | the test floor ended 16 blocks out; Paper's superflat is infinite and the stroll reaches 17 | test setup (floor 48 blocks out) |
| `t58` calf E13 `head` | Paper's `Entity.snapTo` also sets the head rotation (a Paper patch); vanilla keeps the constructor's | **Plank parity bug, fixed globally** (a bred child's head rotation) |
| `t200` (Paper) / `t211` | entity activation range (item 8) | plugin and Plank lockstep mode turn it off |
| `t200` hen egg item `yaw`, `mot`, egg time | `ItemEntity`'s field initializer `bobOffs` draws one float between the UUID and the yaw; Plank never drew it, at any of its 20 item spawn sites | **Plank parity bug, fixed globally**: `item::constructor_yaw` draws both; every later `E` draw after any item spawn was shifted |

Fixing the `bobOffs` draw first broke the wither trace oracle (`m11c2_ws_wither_trace_matches_the_oracle`,
which had matched all 241 ticks): its spawn explosion drops items, and Plank drew their positions
from `E` (vanilla's `Block.popResource` uses the level random) and their constructor motion before
the UUID (vanilla draws UUID, `bobOffs`, yaw, then motion). Both are fixed too (`item::RANDOM_MOTION`
lets the spawner draw the motion in order); the oracle matches all 241 ticks again, which is
independent confirmation of the `bobOffs` finding against a Paper trace.

The last two are genuine parity bugs: they change real behaviour (the `E` stream after every item
drop, and a calf's head rotation on the tick it is born), not only the test mode. They are the
kind of finding the differential exists for: none of the existing oracle suites could see them,
because those compare aggregates, not the stream.

Not covered yet: the real server (the replay world is `plank-game`'s `MemoryWorld`), several
levels, brains, and larger scenarios (phases 2 and 3).  Cost: each iteration is one Paper
boot plus a build, about 8 to 10 minutes on a cold VM.

## The Plank side as a plugin-shaped extension

The Plank half is `plank_game::lockstep::Lockstep`, a `GameHooks` implementation, not code in the
tick loop, so it can later be re-exposed as a first-party plugin of Plank's own plugin system
(M14) with the same shape as the Paper test plugin:

| Paper test plugin (`Lockstep.java`) | Plank extension (`plank-game/src/lockstep.rs`) |
|---|---|
| `/lockstep begin <seed> ...` command | `Lockstep::begin(world, seed, spawning_chunks)` (a plugin command would call it) |
| reseed `E`, `L`, `soundSeedGenerator`, Moonrise randoms by reflection | `MemoryWorld::seed_lockstep`: `entity_random`, `random`, `tick_random` from the seed |
| every activation range set to 0 | `ActivationState::disable` |
| `ServerTickEndEvent` listener writing one record per tick | `GameHooks::tick_end(scope, &TickEnd { game_time, world })`, a read-only hook; `Lockstep` appends a record |
| spawn through the API (`world.spawn`, then `finalizeSpawn(COMMAND)`) | `lockstep::spawn_like_plugin` |
| dump file `plugins/PlankSeed/<name>.txt` | `Lockstep::text()` (the same format, Java number formatting included) |

`tick_end` is a new hook in the hooks layer (default: ignore); a host that wants it calls it after
a level's tick (the in-memory replay world does; the application can). It is read-only on
purpose: a plugin API for observing worlds needs a read view, and the event lends the level for
the duration of the call. Seeding is the one thing a plugin cannot do through events, so a
future plugin API would expose it as an explicitly test-only capability of the extension, off in
normal play.

## Risks

* **Residual nondeterminism on Paper** that the plugin does not know about (a source not in
  the inventory, a thread race, a hash order that changes between JVM starts). Mitigation: the
  Paper-vs-Paper run is the gate of every new scenario and runs before any Plank comparison;
  the `#streams` line localises what the reseeding missed.
* **Constructor-order fidelity.** Exact parity needs every draw of every goal in vanilla's
  order (ADR 0023, risk 1). The lockstep tool turns this from a risk into a worklist: each
  scenario fails at its first wrong draw.
* **Reflection on server internals** breaks when Paper renames a field. The plugin is test-only,
  pinned to the Paper build of the compose file, and logs each field it could not find.
* **Freeze.** See "Two ways to advance the game".
* **Perf of the dump.** Per-entity text per tick is fine for tens of entities; large scenarios
  dump every N ticks or a filtered set.
* **Scope creep.** The tool compares simulation state, not packets; packets stay with the
  Docker suites.

## Phase 2 results: the real server, by command (`worldlab mobs --lockstep`)

`worldlab mobs --scenario S --lockstep [--seed N] [--ticks T]` runs one Paper (with the plugin)
and one Plank (in-process) with no client and diffs their dumps (`lockstep/paper.txt`,
`plank.txt`, `report.md`; `--server` runs one side, `--compare-only` diffs dumps already in
`--out`). Plank's side is `/lockstep`, a test-only command registered only when
`ServerSettings::lockstep` names an output folder (off by default). The sub-commands exist on
both servers: `init` (every entity ticks: no activation ranges; before any entity exists),
`force x1 z1 x2 z2` (chunks that are loaded and entity ticking with no player: Paper
force-loads them, Plank asks for a ticket every tick), `seed n`, `begin seed ticks name`
(reseed, record 0, then one record per stepped tick, at the end of the overworld's tick) and
`status`. The wrapper freezes the game, forces the 5 x 5 chunks around the scenario's first
stand, sends the scenario's rules, builds and `mob` lines (each `summon` preceded by
`lockstep seed <seed + k>`, so the draws of a summon do not depend on the summons before it),
begins and steps. UUIDs are not compared (their draws precede the reseed).

`--against <dump>` compares Plank with Plank and needs no Paper: the dump of a base build is the
reference for a candidate build with the same scenario, seed and ticks, and every field counts,
the UUIDs included. A scenario is only usable for this if the base build matches itself in two
runs; for brain mobs that needs the level's shuffle random, which the lockstep mode seeds too
(one per level, so this does not make them match Paper: mismatch 3 stands). It covers simulation state with no player online, not packets.

Findings:

* The real server already draws Paper's per-tick `tickChunks` seed (`nextLong`) in its spawning
  step; the in-memory replay's two bounded draws were the same two steps.
* A mob decoded from NBT without `Rotation` had the constructor's random yaw (and head and
  body); `Entity.load` makes all three 0 (fixed: the decode sets yaw, head and body from the
  tag). It was the first divergence of every summoned mob.
* `mobs/pasture` (21 mobs, 1800 ticks) and `mobs/rails` (two minecarts, one with a pig, a hopper
  minecart, a boat, powered and detector rails, a hopper pulling from a chest; 1800 ticks) match
  Paper bit for bit once the dump's number text matches Java's (`Float.toString` ties to the even
  digit, at least two digits: `4.9E-324`). The rails' known difference (pig passenger, carts
  stalling after about 20 s) does not show with no player present.

## Clean-room and licensing

The plugin is original code under GPLv3 and compiles against the pinned Paper runtime as a
dependency, like any plugin. It does not copy or paraphrase Mojang or Paper source: it reads
field names and behaviour from the server it runs on and describes them in its own words, and
the dump format and seeding rules are Plank's. Nothing from `reference/` is pasted into the
repository; this ADR cites class and field names only as the names of what the plugin
reflects on.

## Phased implementation plan

0. **Spike (this ADR's code).** Pasture on Paper: two fresh servers, same seed, identical dumps;
   a different seed differs; frozen-and-stepped compared and reported.
1. **Plank pasture (done for the in-memory replay, see Phase 1 results).** Seed hook (`BlockChanges::new` takes the test seed), the dumper in
   Plank's format (in-memory replay first, then the real server), the diff and report in
   `plank-worldlab` (`lockstep` subcommand), reusing the scenario files' `fill` and `mob`
   lines for setup on both sides. Fix mismatches 2, 5 and 6 as the first divergences show them.
2. **Generalise.** Scenarios: rails, a herd with breeding, a farm, zombies and skeletons
   (combat draws); mismatch 1 (shared `E`) and 7 (tick order). Fields: goals, effects,
   equipment, inventory, block changes.
3. **Brains.** Per-list shuffle randoms on both sides (mismatch 3), reflection over brains on
   Paper; villagers and piglins scenarios.
4. **Reuse.** Isolated multi-VM runs (each scenario seed is independent, so seeds shard
   trivially); optimisation-regression checks that need no Paper at all (a Plank dump of the
   last good commit against the working tree, with Paper dumps kept as pinned fixtures of
   the Paper build); a divergence bisector that names the first bad tick.
