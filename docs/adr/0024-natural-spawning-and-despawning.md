# ADR 0024: Natural spawning and despawning

- Status: Accepted (2026-12-06)
- Amends: [ADR 0023](0023-mobs-ai-and-pathfinding.md) (the mob tick's despawn reset stub becomes
  the full `checkDespawn`; mobs gain a mob-on-mob mount relation; `Species` gains fifteen kinds)
  and [ADR 0022](0022-plugin-hooks-and-events.md) (the spawn reasons `TrialSpawner`,
  `SlimeSplit`, `Explosion` and `Bucket`, the pre-spawn hook and the M11b mob hooks)

## Context

M11a made six mobs live but nothing spawned and nothing despawned. M11b makes an ordinary
overworld session populate and depopulate the way Paper does: natural spawning by category with
per-player caps, the creature pass of a newly generated chunk, structure spawn lists, despawn
ranges, local difficulty from the time players spent in a chunk, mob spawners and trial
spawners, jockeys, and fifteen more species (creeper, spider, cave spider, enderman, slime,
witch, pig, sheep, squid, glow squid, cod, salmon, pufferfish, tropical fish, bat) so that
the counts a player sees are meaningful. Four facts shape the design:

- **Hidden draws.** The natural loop makes level-random draws in vanilla's order, some of them
  inside placement rules and inside `finalizeSpawn`. Seeded parity needs every one of them, and
  a kind Plank does not simulate must still consume the draws that come before its construction.
- **Player-dependent rules.** Caps, distances, buckets and despawn all read the players, so a
  player-less unit test cannot accept them.
- **Cost.** A naive implementation scans every entity and every player for each of thousands of
  candidates per tick. Mobs at scale already dominate the tick ([benchmarks](../benchmarks.md)).
- **Two places spawn mobs at generation time.** World generation stores structure mobs in the
  chunk, and the creature pass spawns animals into a chunk that was just generated. Both must
  agree with what the same kind does at runtime.

## Decision

### The split between the application and the domain (design D1, D2)

`plank-app::game::spawning` owns what needs the application's data: the per-level
`SpawnScheduler`, the `NearbyPlayers` index and the chunk-generation creature pass. It calls the
domain with a block-world view over the chunk manager. `plank-game::entity::mob::natural` owns
the rules: the cycle's `SpawnState`, `spawn_category_for_chunk`, the pack loop, the spawn lists
and their structure overrides. The domain never sees a chunk holder or a network player; it sees
the `NearbyPlayerAccess` trait (owners of a chunk, the chunk's allowance, record a spawn, record
a backoff).

The scheduler runs once per level tick in chunk phase 5, after the spawning-chunk collection is
current and before random block ticks:

1. The spawning chunks are the entity-ticking chunks, in their list order, whose centre is
   closer than a non-spectator player's spawn radius (the view distance clamped to 8 chunks,
   Paper's `mob-spawn-range` default; horizontal distance). Paper does not shuffle them under
   per-player caps, and its list holds the chunks around a player from the nearest outwards
   (the order its chunk loader makes them tick), so the caps fill from the chunks near the
   player first; Plank's list joins in the same order (ADR 0017).
2. Every spawning chunk gains one tick of `InhabitedTime` (below), also with spawning off.
3. One draw of the level random stands for Paper's per-tick chunk shuffle seed.
4. With `spawn_mobs` on and a player present, `SpawnState::build` makes the cycle's single pass
   over the entity store: category counts, each owner's per-category counts, and the spawn-cost
   potential field. Then each chunk, for each of the seven spawnable categories, runs
   `spawn_category_for_chunk` when the category is due and the chunk's allowance is above zero.
   The `spawn_monsters` rule skips the monster category. Creatures are due only when the game
   time (never the day time, which a stopped daylight cycle freezes) is a multiple of 400 ticks
   (Paper's persistent animal cadence); every other category is due every tick.

### Per-player caps and the nearby-player buckets (design D2, D3)

Paper's per-player caps are on, so the global category cap is not a second gate (its arithmetic
survives as a diagnostic). `NearbyPlayers` is rebuilt at the start of each spawn phase from every
player entity in the level (spectators and dead bodies included, as Paper's nearby-player map
adds them) and maps every chunk of the square around a player at its tick view distance
(`min(simulation distance, view distance)` chunks; 21 by 21 at the defaults) to the sorted
indices of the players that own it. Each player has eight category counts and eight
backoff counters. A chunk's allowance for a category is the smallest remaining capacity
(`limit - count - backoff`, floor 0) over its owners, or 0 when nobody owns it. The limits are
Paper's defaults per player: monster 70, creature 10, ambient 15, axolotls 5, underground water
creatures 5, water creatures 5, water ambient 20.

A successful spawn adds one to the counts of every owner of the candidate's chunk at once. A
cancelled or aborted pre-spawn adds one to their backoff, and backoff decays by one at the next
rebuild. That backoff is Paper's own per-player mob count backoff (its cancelling-pre-spawn
improvement): a cancelled or aborted `PreCreatureSpawnEvent` charges every tick-view owner of
the candidate chunk once, the charge counts exactly like a mob in `getMobCountNear`, and it
bleeds off one per tick — so a plugin cancelling every spawn throttles natural spawning for
that player instead of letting it retry at full rate. Entity counts come from the one store pass of `SpawnState::build` and then from the
running increments, never from a scan per candidate; players are looked up through the buckets.
Persistent mobs do not count toward a cap, and neither do mobs Paper does not count for spawning
(spawner, split, converted, patrol, raid, portal and bred spawns, and mobs requiring custom
persistence): only natural and chunk-generation spawns count, by their stored spawn reason.

### The pack loop and its oracle (design D4, D5)

`spawn_category_for_chunk` is vanilla's `spawnCategoryForChunk` with Paper's per-player cap. The
allowance is read before any draw, so a chunk without one draws nothing. The start column comes
from the level random `L`: x and z inside the chunk, y between the level's bottom and the first
free block above the world-surface heightmap, inclusive. A start on the bottom layer spawns
nothing. `spawn_category_for_position` then runs three packs from the same start column:

- a pack draws its attempt budget (`ceil(nextFloat * 4)`) and each attempt moves x and z by two
  differences of `nextInt(6)`; x and z restart from the start column for every pack;
- an attempt needs a nearest player (alive, not a spectator) farther than 24 blocks, a loaded
  candidate block and a candidate farther than 24 blocks from the level spawn; otherwise it is
  skipped but its budget is used;
- the first attempt that qualifies picks the pack's weighted spawn entry (in a
  `reduce_water_ambient_spawns` biome a water-ambient pick first draws a float and gives up
  below 0.98) and replaces the budget by the entry's sampled size, attempts already made
  included;
- Paper's pre-spawn hook follows (below), then the type checks (category, the far-from-player
  rule, `canSummon`, the spawn list at the candidate, the placement position, the type's
  placement rule, a spawn box free of collisions), the spawn-cost budget, construction with a
  yaw draw, the mob's own distance, rule and obstruction checks, and `finalizeSpawn`;
- a mob added counts toward the cluster; reaching the per-player allowance or the species'
  `getMaxSpawnClusterSize` ends the whole position, and a species' `isMaxGroupSizeReached` (the
  fish schools) ends the pack. A cancelled add checks the same limits with unchanged counts.

A selected kind Plank does not simulate ends its pack once its entry and size are drawn: every
draw before construction is kept and nothing is created.

Placement is one shared service (`entity::mob::placement`): placement types, per-kind position
checks (ground, water, lava, no restriction), the type's rule and the mob's rule (both take an
explicit `L`) and the obstruction check. Reinforcements, natural spawning, the generation pass
and spawners call the same entry points, and no caller substitutes the entity random for `L`.

The oracle for all of it is the official 26.3 jar, run headless on fixture columns outside the
repository. The repository keeps only digests (`spawn.digest`: 46 `C` lines for the pack loop,
69 `R` lines for the placement rules of every kind on grass, ground, water and lava columns,
with and without a player). `m11b_natural_single_position_matches_the_spawn_oracle` replays
the `C` cases and compares the candidates that passed the type checks, the mobs added (position
and yaw bits) and the level random's next long, so positions, packs, picks, budgets and caps are
all compared. 44 of the 46 cases match; the two that pick a donkey and a zombie villager are
listed as known differences because those kinds are not simulated.

### Spawn reasons and hooks (design D6)

Existing reasons stay stable and distinct: `Natural`, `ChunkGen`, `Spawner`, `SpawnerEgg`,
`DispenseEgg`, `Mount`; M11b appends `TrialSpawner`, `SlimeSplit`, `Explosion` and `Bucket`.
Two hooks cover a spawn:

- `entity.pre_spawn` (Paper's pre-spawn event) runs after a candidate is selected and before
  anything is constructed or checked. Its outcome is continue, cancel this candidate (the pack
  goes on) or abort (the position ends); cancel and abort both charge the owners' backoff.
  Natural spawning and spawners ask it.
- `entity.spawn` is the existing cancellable add gate. A cancel discards the entity and its
  passengers. Natural spawning, spawners, trial spawners, spawn eggs and the jockey mount all
  go through it with their own reason.

A mob removed by despawn is observed as `EntityRemoved` with cause `Despawn`; it is not a
cancellable event, as in Paper.

### Despawn (design D7)

`check_despawn` runs at the mob tick's existing position, before the entity's own tick and
whether or not the activation range throttles it. In order:

1. On peaceful difficulty a monster is removed.
2. Persistence: a mob is persistent when `persistence_required` is set, when it carries a
   custom name, when it rides a vehicle, or when its species asks (a converting zombie or
   husk or skeleton, an enderman holding a block, a fish from a bucket). `removeWhenFarAway`
   is false for animals except a chicken jockey.
3. The nearest player is alive and not a spectator (`PLAYER_AFFECTS_SPAWNING`); without one
   nothing happens.
4. Beyond the hard range an eligible, non-persistent mob is removed at once.
5. Within the soft range `noActionTime` resets to 0, even for a persistent mob. Beyond it, a
   non-persistent, eligible mob idle for more than 600 ticks draws `E.nextInt(800)` and leaves
   on 0. The draw is conditional, so its order matches vanilla's.

The ranges are Paper's `despawn-ranges` defaults held in `WorldContext::despawn_ranges`:
soft 32 and hard 128 blocks for every category, compared as a sphere (Paper's default shape;
the cylinder shape is implemented behind the same struct). There is no configuration surface
yet, so the table is a named default.

### InhabitedTime and local difficulty (design D8)

Each chunk stores `InhabitedTime` in its existing anvil field. Every spawning chunk increments
it once per level tick, saturating at `i64::MAX`, and the value is saved and reloaded.
`DifficultyInstance::at` reads it, so the difficulty-scaled rolls (armour, the special
multiplier, spider effects, zombie reinforcements) use the real chunk. World generation takes
explicit facts rather than defaults, see below.

### The chunk-generation creature pass (design D8, D9)

A newly generated chunk gets vanilla's `spawnOriginalMobs` once: the pass runs when the chunk is
first lit, on the live level and before the chunk ticks, for generators whose settings allow mob
generation (superflat, debug and empty worlds, and noise settings that disable it, have none).
Two randoms take part, as in vanilla: the generation random (a legacy source with the chunk's
decoration seed) drives the probability loop, the entry, the pack size, the start column, every
yaw and every move; the region random (the settings' `worldgen_region_random` at the chunk
corner) drives the type rules and `finalizeSpawn`. The level random is untouched. Each member
gets up to four attempts and spawns with reason `ChunkGen`. A golden of vanilla's pass
(`testdata/chunkgen.txt`: the mobs as IEEE bits and both randoms' next longs) pins it.

### Structure overrides (design D9)

Spawn lists are asked structure-first (`spawn_list_at`): a monster above nether bricks inside a
valid fortress box takes the fortress list; otherwise each structure referenced by the chunk
(in saved order) that overrides the category is tested, and its list replaces the biome's when
a valid start has a piece containing the position (`piece` overrides: swamp huts) or a bounding
box, grown by the terrain-adaptation margin, containing it (`full` overrides: monuments,
outposts, bastions). An empty override list disables the category (monuments empty axolotls,
ancient cities empty creatures). `plank_world::structure_bounds` reads the saved structure
data directly, so the query loads and generates nothing. Biome spawners and spawn costs are
decoded from the generated registry data and structure overrides from the generated worldgen
registry; M11b adds no second source of truth.

### Generation facts as one source (design D9)

World generation reads the difficulty, the overworld clock, the game time and the moon
brightness from one `GenerationFacts` value that the application publishes to the generator
once per tick (`ChunkGenerator::set_generation_facts`). The live feature placer builds the same
value from the level's environment. There is no "new world" default on the live path; a
generator nobody configured carries the defaults of a new world (easy, time 0, full moon). The
vindicator's axe roll, the cat variants under a bright moon and the camel pose tick read these
facts. A supported structure mob is decoded into the same `Mob` record and species state used
at runtime; kinds Plank does not simulate stay opaque NBT in the chunk. A baby zombie that
rolls a new chicken jockey at generation spawns the pair as vanilla does.

### Spawners and trial spawners (design D10)

Both are block-entity state machines ticked by `be_tickers` in the existing block-entity phase,
adding mobs through the ordinary construct, finalize and add path (`Spawner` and
`TrialSpawner` reasons). Their saved fields round-trip even when a later milestone owns an
option. A normal spawner decodes `BaseSpawner`'s keys with Paper's int overrides, works only
with the `spawner_blocks_work` rule on and a player in range, and spawns with Paper's order of
`L` draws; its delay resets from the level random. A trial spawner keeps the saved transition
graph (inactive, waiting for players, active, waiting for reward ejection, ejecting reward,
cooldown) with player detection every 20 ticks, per-player scaling, tracked-mob cleanup,
wave end, reward ejection and the update level events. Spawn eggs on spawners and trial spawners
replace the configured entity and mark and broadcast the block entity before the item is
consumed; spawn eggs also work on a water or lava source and in dispensers.

### The narrow mob-on-mob mount seam (design D11)

The approved plan reserves vehicles and riding for M11d, but chicken and spider jockeys are
M11b scope. `entity::mount` adds only a mob-on-mob relation: `EntityBase` keeps a vehicle id and
passenger ids (both sides in step), `mount`, `dismount`, `tick_passengers` and `position_rider`
position the rider by the vehicle's passenger point, recursion saves and loads `Passengers`,
and adding or removing a pair is atomic (a cancelled half discards the pair). A riding mob is
persistent. There is no player riding, saddle, steering, vehicle physics or leash. A mob rider
does not steer its vehicle.

### Species

Each of the fifteen kinds has its record, NBT, metadata, attributes, navigation, spawn checks,
core AI, interactions and death mechanics in `entity/mob/kinds/<kind>.rs` behind the exhaustive
dispatch of M11a. A kind is not marked simulated to make counts rise. The camel husk stays an
M11c kind: its roll's draws are kept and no placeholder species exists.

## Consequences

- A survival session populates the overworld and depopulates it with Paper's caps, ranges and
  cadence; `differential_spawning` and `spawning_e2e` ([testing](../testing.md#spawning-m11b))
  and the world lab's `spawning` mode check it, with the oracle digests pinning the draws.
- Performance is a release criterion: natural spawning uses the player buckets and the one
  store pass, never a whole-world or whole-player scan per chunk.
- The domain stays testable without the application: `MemoryWorld` gained seeded placement,
  structure-bound and spawning-chunk helpers, and the testkit one real-player spawn step.
- The remaining differences are listed in
  [Mobs (M11b)](../known-differences.md#mobs-m11b).
- Paper's configuration is not exposed; category limits, intervals, despawn ranges and shape
  and the spawner tick rate are named defaults behind domain structs until a configuration
  milestone.
