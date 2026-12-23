# ADR 0023: Mobs, AI and pathfinding

- Status: Accepted (2026-11-29)
- Amends: [ADR 0020](0020-entities-living-and-damage.md) (entity UUIDs are drawn from the
  level's entity random, no longer from the operating system's random; `EntityKind` gains
  `Mob`; mobs keep their `LivingState` in the store, as its consequences foresaw) and
  [ADR 0017](0017-scheduled-ticks-and-tick-phases.md) (the block mutation seam also notifies
  navigating mobs and the path type cache)

## Context

M11 brings mobs in five sub-milestones ([roadmap](../roadmap.md)). M11a lays the core every
later mob builds on: the mob record, the AI (goal selectors, brains with memories, sensors and
behaviors, the four controls, sensing and targeting), every pathfinding evaluator and the
navigations, the mob tick with Paper's activation range for mobs, death and drops, the generic
breeding core, and six reference mobs: zombie, husk and skeleton (goal mobs that fight), cow
and chicken (goal mobs that breed), and the armadillo (the smallest complete brain). The
vanilla source behind it is large (about 76k Java lines for all of M11), and four facts shape
the design:

- **Aliasing.** A mob's AI reads and writes the world, other entities, players and its own
  record in one tick. A Rust entity store cannot lend the record and the world at once.
- **One shared random.** Paper replaces each entity's own random with one `SHARED_RANDOM`, so
  every draw of every entity, AI included, is one stream. Seeded parity needs every draw in
  vanilla's order, constructors included.
- **Hash orders.** Brains keep memories, sensors and activities in hash structures; Paper's
  goal selector and attribute maps add more. Some orders vary per start (spike X0).
- **Clocks.** Paper's trackers and its activation range follow the server loop counter, which
  runs at wall-clock pace while `/tick freeze` holds the world (spike X0).

## Decision

### The mob record and the detach pattern (design D16)

`EntityKind::Mob(Box<Mob>)` with `Mob { living, mob, species, ai }`:

- `living: LivingState` is the M10 living state, now kept in the store for mobs;
- `mob: MobState` is `Mob`'s own state: target, equipment and drop chances, persistence,
  handedness, `NoAI`, awareness, the leash compound (round-tripped only), home, the death loot
  table, the body (head and body yaw, inputs, `noActionTime`, the ambient timer), the ageable
  and love fields, the last attackers, and an `ai_inbox`;
- `species: Species` is an enum of per-kind data (zombie flags and conversion trackers, the
  chicken's egg timer, the armadillo's state and scute timer, variants);
- `ai: Option<Box<MobAi>>` holds the goal and target selectors, the optional brain, the
  navigation, the move, look, jump and body rotation controls and the sensing cache.

During its own tick the mob's `MobAi` is **detached**: taken out of the record, ticked against a
`MobCtx { world, players, id }`, and put back only if the record still exists and the mob is
not dying. Everything another rule may read or write meanwhile stays in the record (health,
target, equipment, body, age and love, `noActionTime`). Writes aimed at a detached AI go to
`MobState::ai_inbox` as `AiNote`s (a memory set by a hurt in the mob's own step, an equip, a
block update) and are applied first at reattach. Block updates that reach the detached mob's
navigation wait in `WorldContext::mob_tick.pending` and are flushed right after the mob's own
`set_block` (a door broken, a turtle egg removed), as vanilla recomputes at that moment. A rule
acting on another mob's AI (a partner's breed target) goes through `MobCtx::with_other_ai`:
only one mob is detached at a time. `EntityBase` stays the single source of truth for fire, air,
frozen ticks, invulnerability and fall distance; `StoredMobLiving` (the `LivingCtx` for stored
mobs) mirrors them into the living state around each pipeline call, so `living::damage::hurt`
runs unchanged for mob victims.

`MobCtx` is the AI's port: the record, the three randoms, game time, rules, environment, hooks,
attributes, local difficulty (`world::difficulty::DifficultyInstance`, from the chunk's
inhabited time and the moon), `LivingFacts` snapshots of any living entity (stored mobs and
players alike), index-ordered box queries, the nearest player in join order, `set_target`
through the `entity.target` hook, hurts (the player port for players, `hurt_stored` for mobs),
sounds and entity events.

### Goals (design D13)

`GoalSelector` keeps goals in **insertion order**, never sorted by priority; a removed and
re-added goal goes last. Flags are a `u8` bitset (MOVE 1, LOOK 2, JUMP 4, TARGET 8, Paper's
optimisation) taken lowest bit first, with vanilla's stale locks and its start-then-preempt in
one tick. The target selector ticks before the goal selector; a full tick runs when
`tickCount + id` is even or `tickCount ≤ 1`, otherwise only the running goals that ask for every
tick. `GoalKind` is an enum of goal structs (about 20: float, panic, strolls, look, tempt,
follow parent, breed, restrict and flee sun, avoid entity, melee, ranged bow, spear use, break
door, remove block, hurt-by and nearest-attackable target, move through village), each with
vanilla's flags, draws and Paper's hook points. Goals and behaviors reach the navigation through
the `Navigator` trait, so they are unit-tested on a scripted `RecordingNavigator`.

### Brains (design D14, D15)

`Brain` keeps memories in a fixed array indexed by `MemoryId` (all 115 ids of 26.3 in registry
order) with vanilla's expiry (a memory set at tick T with time to live N is present at T + N and
gone at T + N + 1) and its registration rules. Sensors are an enum with their scan rate and a
first delay drawn from the entity random in list order at construction (and again when a
`Brain` key is loaded). Behaviors are an enum tree: timed leaves (durations from the level
random), one-shots, and gates (ordered or shuffled, run-one or try-all). Activities run in a fixed
order (CORE, IDLE, PANIC, then registry order) with requirements and erase-on-stop. Where Paper's
order is a hash order, Plank uses registry order and suites compare memory sets and `Brain` NBT
as sets. The `RunOne` and gate shuffles draw from a separate per-level shuffle random, because
Paper's per-list random is unseeded and can never be matched; seeded comparisons stop at the
first `RunOne` start and are statistical beyond it.

### Pathfinding and navigation

`entity::ai::path` ports `PathFinder` (A* over a node arena keyed by vanilla's lossy node hash,
cleared and reused per search, vanilla's binary heap with its tie rules, Paper's caller-ordered
targets, the visited-node cap of follow range × 16), the path types and the per-state
`isPathfindable` table, the four node evaluators (walk, swim, fly, amphibious) and the per-type
path profiles and maluses. Costs accumulate as `f32` in vanilla's order. The per-level
**`PathTypeCache`** (4096 direct-mapped slots, as vanilla's) lives in `WorldContext` and is
invalidated by the block mutation seam: `world::set_block` with the clients flag calls
`navigation::on_block_updated`, which clears the slot and asks every navigating mob (an
insertion-ordered set in the store) whether its path must be recomputed (Paper's
`update-pathfinding-on-block-update`, on). `entity::ai::navigation::PathNavigation` covers the
ground, water, fly, amphibious and wall-climber navigations (surface search, door flags, sun
and cauldron trimming, waypoint advance and corner cutting, the stuck and timeout checks,
delayed recomputes, Paper's world-border check, `entity.pathfind` and the failure throttle).
`random_pos` ports the random position helpers with their draws in vanilla's order.

### The travel hoist

`LivingEntity.travel` (ground, air, fluids, gliding, climbing) moved from the application's
player physics into `living::travel`, behind a `TravelBody` trait whose move step is pluggable:
the player keeps its fixed-body shim (the server does not move players), and `MobTravelBody`
moves a stored mob through `Entity.move` with fall distance and block reactions. A mob's inputs
(`xxa`, `yya`, `zza`, speed, jumping) arrive as a `Drive`; players pass none and behave exactly
as before.

### The mob tick

Mobs run in the entity phase's tick list (step 6b) in Moonrise order. Before each entity's tick
the level runs `checkDespawn`'s part that M11a needs: a mob within 32 blocks of a live
non-spectator player gets `noActionTime` reset (without it the strolls stop after 100 ticks).
The active tick follows vanilla: the living base tick and the ambient roll, then `aiStep` with
`serverAiStep` (sensing reset, selectors by the alternate-tick rule, navigation, the species'
custom step where brains tick, the controls), the jump (`entity.jump`), travel, block effects,
freezing and pushing with Paper's collision cap; then `Mob.aiStep` (data-driven sunburn through
`#burn_in_daylight` and the `gameplay/monsters_burn` environment attribute, loot pickup, the
species step, breeding), body rotation and the control flags every 5 ticks.

### Three randoms (design D5; U3 amends ADR 0020)

Each level has three: `E`, the entity random (Paper's `SHARED_RANDOM`); `L`, the level random;
`G`, the brains' shuffle random. Constructor draws use `E` in a fixed order: the **UUID first**
(two `nextLong` with the version 4 and variant bits forced, `util::uuid::insecure_uuid`), then
the body yaw, a brain mob's sensor delays, then species timers. They happen even when NBT is
loaded over the entity afterwards (`entity::nbt::decode_with`). This replaces ADR 0020's
operating-system UUIDs for every domain and application constructor (items, orbs, falling
blocks, TNT, clouds, projectiles, summons), because any missing or extra draw desynchronises a
seeded Paper run. `finalizeSpawn` draws from `L` except the zombie's attribute rolls (`E`);
`EntityType.spawn` takes the yaw from `L` and the ambient sound's pitch from `E`; behavior
durations come from `L`, goal and sensor draws from `E`. Hidden draws are replicated (the
ambient roll of every live mob every tick, `NoAI` included; love particle draws although no
particle is sent; voice pitch for silent mobs). Entity loot rolls from per-table random
sequences (`WorldContext::loot_sequences`, seeded with the world seed) or a non-zero
`DeathLootTableSeed`. Release builds seed `E` and `G` from the operating system, as Paper does.

### Paper's death order (design D7)

A dying mob captures its loot-table and equipment drops (their draws happen, nothing spawns),
draws its experience, draws the death sound's pitch, asks `entity.death` (cancel revives at
full health; the change edits experience, kept drops and the sound), plays the sound and posts
`EntityDied`, then spawns the experience orbs **before** the items, sends entity event 3 and the
`DYING` pose; 20 ticks later entity event 60 and the removal. This is Paper's order (spike X0
confirmed it on the wire), not vanilla's.

### Activation range for mobs (design D12)

Paper's EAR 2 is ported exactly for mobs: activation types and ranges per type, the per-axis
boxes, the wake-up budgets refilled per level per tick, the mob immunity chain in Paper's order
and the leashed-to-player rule. The inactive tick increments `noActionTime`, runs the goal and
target selectors' every-third full tick and ages an ageable mob one step; no sensing, navigation,
controls or travel. Only a villager also thinks in it (Paper's `tickInactiveVillagers`: its brain
and the rest of its server AI step, then gossip decay). The clock is `MinecraftServer.currentTick`: Plank's application sets
it from its own loop counter every tick, frozen ticks included, as Paper does, and
`MemoryWorld::step` counts stepped ticks. Under `/tick freeze` the two servers' loops run on
their own wall clocks, so exact inactive tick counts are not comparable; suites compare
active and inactive classes.

### Plugin hooks

Every M11a mechanic with a Paper event asks its hook in Paper's place and posts its event
([ADR 0022](0022-plugin-hooks-and-events.md), [catalogue](../plugin-hooks.md)): spawn, target,
death, breed, love, age lock, transform, combust, drop and pickup, break door, the turtle-egg
interact, shoot bow and launch, pathfind, jump, interact entity, bucket fill (milking), egg
throw (hatching), and the `EntityRemoved` post-event.

### Testing (design D18; U4)

- **Oracle goldens as digests.** An official-jar oracle prints path types per block state and
  context, path graphs for about 60 fixture terrains (`.fx` scripts shared by both sides),
  `finalizeSpawn` and attribute data per type, difficulty and seed, the goals' `canUse`
  answers, and single-mob traces (per tick: running goals, activities, navigation target,
  position, motion and rotation as raw hex). The full outputs are several megabytes, so the
  repository holds only the `.fx` scripts and digests (`<key> <first 8 bytes of SHA-256 of the
  canonical lines>`) under `entity/ai/testdata/`; a local copy of the oracle text turns a digest
  mismatch into line diffs.
- **A seeded Paper.** A test-only Paper plugin (`docker/paper/seed-plugin`, built in a JDK
  container) reseeds `SHARED_RANDOM` (and optionally each level's random) on command. With the
  UUID draws above, a frozen, stepped Paper and Plank's in-memory replay stay in lockstep for a
  cow and a zombie (exact over 190 ticks, `differential_mobs::seeded_lockstep`). A counting mode
  attributes every draw to its caller for debugging divergences.

### Cross-region notes for M13

AI reads only the region around a mob: targeting within the follow range and the 128-block
line-of-sight ray, reinforcements within 40 blocks, breeding partners within 8,
random positions within the stroll ranges. The level-wide parts that M13's regionized driver
must split are: the nearest-player queries over the level's player list (join order), the
navigating-mob set walked by every block update, the `PathTypeCache`, the loot sequences, and
the three randoms (Folia keeps `SHARED_RANDOM` per region thread; per-region randoms end seeded
parity across regions, which is acceptable because Folia has none either). Later mechanics that
cross regions by nature are flagged now: raids and villager gossip (M11e) and the dragon fight
(M11c2).

### Module layout

```
plank-game  entity/mob/{mod,state,species,nbt,living,spawn,equipment,tick,death,despawn,
              sounds,push,breeding,drops,attack,pickup,convert,trace}.rs
            entity/mob/kinds/{mod,zombie,husk,skeleton,cow,chicken,armadillo}.rs
            entity/ai/{mod,control,sensing,targeting,random_pos}.rs
            entity/ai/goal/{mod,selector,movement,look,animal,combat,target,door,block}.rs
            entity/ai/brain/{mod,memory,sensor,behavior,activity,nbt}.rs
            entity/ai/brain/behaviors/{mod,swim,panic,look,walk,temptation,love,cooldown,
              stroll,idle}.rs
            entity/ai/path/{mod,types,node,heap,path,finder,context,cache,fixture}.rs
            entity/ai/path/evaluator/{mod,walk,swim,fly,amphibious}.rs
            entity/ai/navigation/{mod,ground,water,fly,amphibious,wall_climber}.rs
            entity/projectile/mob_shot.rs   living/travel.rs   loot/entity.rs
            world/difficulty.rs   util/uuid.rs
plank-app   game/entities/{mob_view,summon}.rs, mob arms in game/{combat,tracking,interaction}
plank-data  mob_data.rs (category constants, spawn placements, mob sounds), entity loot tables
```

## Consequences

- One mob record serves every later species: M11b to M11e add `Species` variants, goal and
  behavior kinds and navigations, not new seams. Each kind Plank does not simulate yet stays an
  opaque stored compound.
- The detach pattern keeps the store borrow-safe without interior mutability; the price is the
  inbox and pending-update rules, which every new rule touching another mob's AI must respect.
- Seeded runs against a seeded Paper are exact while no unmodelled draw happens (a player
  joining, an entity Plank does not create); beyond that point comparisons fall back to
  structural and statistical modes, as in M10.
- Hash orders Paper does not keep stable are replaced by registry or insertion order and
  compared as sets; Paper's unseeded `RunOne` shuffle makes brain idle choices statistical.
- The golden digests keep the repository small, at the cost of needing the oracle text for a
  readable diff.
- Performance rests on the activation range, the reusable node arena, the path type cache and
  vanilla's search caps; `plank-game/examples/mobs_bench.rs` measures the plan's target
  ([benchmarks](../benchmarks.md)).
