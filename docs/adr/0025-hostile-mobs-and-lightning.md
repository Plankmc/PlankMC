# ADR 0025: Hostile mobs and lightning

- Status: Accepted (2026-12-09)
- Amends: [ADR 0023](0023-mobs-ai-and-pathfinding.md) (the brain library gains its second
  half, mobs steer the vehicles they ride, a conversion carries its own parameters),
  [ADR 0024](0024-natural-spawning-and-despawning.md) (two custom spawners, `Species` gains the
  hostile kinds) and [ADR 0022](0022-plugin-hooks-and-events.md) (seven hooks, the spawn reasons
  `Lightning`, `Patrol`, `Jockey` and `SilverfishBlock`)

## Context

M11a and M11b made twenty-one mobs live and made a survival overworld populate itself, but
every hostile of the nether, the ocean depths and the pillager families was still a stored
compound, and a thunderstorm only changed a number. M11c1 simulates the other hostile mobs of
the first half of M11c, and lightning, so that nights, storms, the nether and the structures
with their stored mobs behave like Paper's. Four facts shape the design:

- **Brains.** The piglin, the brute and the hoglin run on brains, not goal selectors. M11a built
  the brain core and only a few behaviors; these mobs need the rest of the library.
- **Spawners outside the chunk loop.** The phantom and the pillager patrol do not spawn through
  the category loop. Paper runs them as separate per-level spawners with their own cadence, and
  the phantom reads a per-player statistic Plank does not have.
- **Entities that are not mobs.** Lightning, evoker fangs and the shulker bullet are new
  entities with their own tick, tracking and hooks.
- **Hidden draws and two oracles.** Every constructor, `finalizeSpawn` and conversion draws in a
  fixed order, and the official jar and Paper disagree on one shared random's precision.

## Decision

### Species (decisions L8, L9, L12)

Every kind has its record, NBT, metadata, attributes, spawn rule, `finalizeSpawn`, navigation,
goals or brain, drops and death mechanics in `entity/mob/kinds/<kind>.rs`, behind the dispatch
of M11a. The data struct of a kind lives in its own file (precedent: enderman, slime);
`species.rs` only gains enum arms. Shipped:

- the zombie family: drowned, bogged, parched, zombie villager, zombified piglin, giant, and
  the stray and the wither skeleton on the skeleton base;
- the nether: blaze, ghast, magma cube, strider, hoglin, zoglin, piglin and piglin brute;
- the sea, the end and the night: guardian, elder guardian, shulker, endermite, phantom;
- the illagers: pillager, vindicator, evoker, vex, ravager and the illusioner, on a shared
  illager base and a spellcaster base;
- the silverfish (with infested blocks), the sulfur cube, the oozing effect and the camel husk.

The zombie nautilus slipped to M11d: its roll is drawn (a drowned's nautilus jockey) and
nothing spawns, as M11b does for every unsimulated kind. The illusioner shipped. The zombie
villager is complete without villagers (L12): trades and gossip round-trip, the conversion time
stays at -1 and nothing cures it; infection and cures are M11e.

The shared combat behaviors (`StartAttacking`, `StopAttackingIfTargetInvalid`, `MeleeAttack`,
`SetWalkTargetFromAttackTargetIfTargetOutOfReach`), the crossbow helper and the illager base
were written first, as a seam, because five packages needed them in parallel (L8).

### The brain library, part 2 (L13)

The brain behaviors the piglins and hoglins need are implemented: avoidance and anger, memory
operations, passive behaviors, item pickup and admiring, riding, door interaction, backing up,
the crossbow attack and the spear attack. The piglin's brain (admire, barter, the gold rule
that makes it ignore a player wearing gold, hunt, retreat, celebrate) and the brute's live in
their own modules, with the hoglin and piglin sensors as top-level sensor kinds. Idle choices
(`RunOne`, shuffled gates) use the per-level gate random, as in M11a; they are compared
statistically and the deterministic stretch of a trace matches the oracle. Neutral-mob anger
(`angry_at`, universal anger, forgive dead players, the legacy `AngerTime`) is one shared
module used by the enderman, the zombified piglin and the piglins, and it follows a mob through
a conversion.

### Conversions

`convert_to_with` takes the new type, a reason, `ConversionParams` for one or more targets and
a callback run on the new mob. The zombie to drowned, husk to zombie, skeleton to stray, piglin
and hoglin to their zombified forms and pig to zombified piglin paths use it. It makes the
target's constructor and `finalizeSpawn` draws in vanilla's order and carries equipment, name,
persistence and anger over. `entity.zap` lets a plugin keep a struck entity as it is.

### Lightning (L6, L7, L11)

`entity/lightning.rs` is a bolt with a flash and a strike tick, fire and damage rules, a cause
(weather, trident, command, Channeling, trap) and the hooks `weather.lightning_strike` and
`block.ignite`. A thunderstorm strikes through `world/thunder.rs`, run per spawning chunk with
Paper's chance of 1 in 100000 per tick, and may spawn a skeleton horse trap. A strike charges a
creeper, turns a pig into a zombified piglin, cleans copper and is drawn to lightning rods;
Channeling strikes the target of a trident. The rod search uses the application's in-memory
point-of-interest index, which generalises the nether portal index with a second type; nothing
writes a `poi/` region (that stays M11e). The trap draws its roll and makes its bolt visual
only: horses are M11d (L7). A charged creeper's kill drops a head through the new
`killed_entity` seam, called after the death hook.

### Mob-controlled vehicles (L2)

A mob rider steers its vehicle: the controlling passenger's goals and brain use the vehicle's
navigation and move control. This serves strider jockeys, piglin babies on hoglins, the camel
husk with its parched rider, and chicken and spider jockeys. Player riding, saddles, steering
items and vehicle physics stay in M11d. A shulker is not a hard collider (L3): that waits for
M11d, with boats.

### Custom spawners (L4, L5, L11)

Paper runs two spawners per level outside the category loop, and `game/spawning/custom.rs` runs
them in order: the phantom spawner, then the patrol spawner.

- The phantom spawner tries each non-creative, non-spectator player about every 60 to 119
  seconds, from 72000 ticks without rest, with Paper's difficulty and sky rules and the
  `entity.phantom_pre_spawn` hook. Time since rest is an in-memory per-player counter: one per
  tick, zero on death, read from Paper's statistics file when the player joins and never written
  back (L4).
- The patrol spawner uses Paper's order of draws, which is not vanilla's: spawn chance 0.2,
  delay 12000 plus up to 1199, start on day 5, not per player. Every position counts as far
  from a village (L5) until M11e adds points of interest.
- Both are named domain constants at Paper's defaults (L11).

### Other entities

Evoker fangs (`entity/fangs.rs`) and the shulker bullet (`projectile/shulker_bullet.rs`) are
simulated entities. Infested blocks spawn silverfish and ender pearls may spawn endermites.

### Hooks

Seven hooks: `weather.lightning_strike`, `entity.creeper_power`, `entity.zap`, `block.ignite`,
`entity.piglin_barter`, `entity.phantom_pre_spawn` and `entity.spell_cast`. The mob trait
gained `finalize`, `thunder_hit`, `killed_entity`, `travel`, `can_attack`,
`can_use_non_melee_weapon` and `can_stand_on_fluid`, which every kind dispatches.

### Verification (L10)

Official-jar oracle digests (`mobdata_c1`, `spawn_c1`, `trace_c1`, `thunder`, `custom_spawner`,
`convert`, `barter`) pin constructors, spawn rules, single-mob traces, the thunder draws, both
spawners, conversions and bartering; values a mob draws from its own unseeded random are masked.
`differential_hostiles` and `differential_weather` compare structure against Paper,
`hostiles_e2e` checks the player-dependent rules, and three world lab scenarios (`nether`,
`swamp_night`, `storm`) judge emergent behaviour. A metric driven by one random event per run
(`storm`, the siege's travel) is judged per run, on the mean of ten runs, not pooled (L10).
Since M11c1 the spawning scenarios judge every simulated kind's count (`census.kind.*`).

## Consequences

- An ordinary survival session meets the hostiles of the overworld, the nether and the ocean,
  sees thunderstorms strike, and is visited by phantoms and patrols.
- Two oracles disagree on the precision of the shared entity random (Paper returns floats, the
  jar full doubles). Plank follows the jar; the conversion and custom spawner oracle tests
  round as Paper does. The decision is open
  ([known differences](../known-differences.md#mobs-m11c1)).
- Brains compare statistically where a gate shuffles; a few traces match only for their
  deterministic stretch, listed in the known differences.
- Paper's configuration stays named constants (L11).
- Left for later: the zombie nautilus, horses and riding (M11d), villages, cures and raids
  (M11e), the dragon, the wither, the warden and sculk (M11c2).
