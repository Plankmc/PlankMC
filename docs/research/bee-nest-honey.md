# Bee nest honey: where the honey level comes from

An open question: in the `farm` mob world-lab scenario, a few Plank runs ended with
`bee_nest[facing=north,honey_level=5]` while the same runs of the official server
stayed lower (the scenario places one nest and three bees in a flower field; see
`crates/plank-worldlab/scenarios/mobs/farm.txt`). This document reads every official
path that raises `honey_level`, compares each with Plank, and states what can and
cannot explain the observation.

Both official trees were read: `reference/vanilla-src` (26.3) and
`reference/vanilla-src-26.4` (26.4), plus `reference/paper` (Paper's patches on
26.3). The 26.4 tree only refactors the paths below (`ArrayList` instead of
`Lists.newArrayList`, `Optional`-returning input reads, sound overloads without
volume/pitch, `Math.clamp`); no behaviour that touches honey changed between the
two versions, so each path is named once with its 26.3 lines.

## 1. The official paths

### 1.1 The only write of a higher honey level

`BeehiveBlockEntity.releaseOccupant` (BeehiveBlockEntity.java:187-249) is the only
place in the game that writes a higher `honey_level` (`grep HONEY_LEVEL` over both
trees: the other writes are the initial 0 and the resets). It runs for an occupant
that is being released:

* the release is refused first when the level's `BEES_STAY_IN_HIVE` attribute is
  true (night or rain) and the release is not an emergency (196-199), and when the
  block in front of the hive is blocked and it is not an emergency (201-206);
* only when the release status is `HONEY_DELIVERED` (the occupant's stored
  `HasNectar` was true, set by `tickOccupants`, 264-266) does the nectar path run
  (216-229): the released bee's nectar is dropped (which clears the flag and the
  crops-grown counter, Bee.java:627-630), and if the block is in `#minecraft:beehives`
  with a `honey_level` property below 5, the level grows by 1, or by 2 on one draw in
  100 (`random.nextInt(100) == 0`), capped so that it never passes 5 (219-227);
* the random is `level.getRandom()` (211), the level's random, not the bee's. The
  same method draws it once before the honey draw when the hive has a saved flower
  position, the released bee has none, and the flower is taken (212-214). So the
  draw order is: flower float (conditional), then the 1-in-100 int;
* the new state is written with `level.setBlockAndUpdate` (226).

### 1.2 A bee entering with nectar

`BeehiveBlockEntity.addOccupant` (162-181) stores a bee only while fewer than
`MAX_OCCUPANTS` (3) are inside. `Occupant.of` (381-390) saves the bee, drops the
ignored keys, reads `HasNectar` from the saved data and sets
`minTicksInHive = 2400` for a nectar bee, `600` otherwise (the constants at 84-86;
`MIN_OCCUPATION_TICKS_NECTAR` is private, the nectarless one public). The bee's
saved flower position becomes the hive's when the hive has none, or on a level
`nextBoolean` (169-171). The bee is then discarded (178).

### 1.3 The wait inside

`BeehiveBlockEntity.BeeData` (333-353) keeps the saved occupant plus `ticksInHive`,
started from the occupant's saved value. Its `tick()` reads
`ticksInHive++ > occupant.minTicksInHive`: the comparison uses the value before the
increment, so the first release attempt is on the tick after the saved ticks pass
the minimum. `toOccupant()` (346-348) hands the incremented ticks to the release and
to the saved data again. `serverTick` (279-287) runs `tickOccupants` (255-277), which
releases each ready occupant in list order and removes it only when the release
succeeded, then draws one level double while the hive is not empty for the work
sound (281).

### 1.4 What the bee contributes

* The nectar flag is the synched flag 8 (`hasNectar`/`setHasNectar`,
  Bee.java:485-496). `setHasNectar(true)` also resets the no-nectar counter. It is
  set when the pollinate goal stops after more than 400 successful pollinating
  ticks (1152-1161), and cleared by `dropOffNectar` on delivery (627-630).
* `BeePollinateGoal` (1075-1250) draws from the bee's own random: the 20..60 retry
  wait (1111), the 200-tick wait after stopping (1159, 1174), the hover position
  change int and two float offsets (1199-1215), and the sound float (1206-1208).
* `BeeGrowCropGoal` (941-1000) grows crops below a nectar-carrying bee; its draws
  (`nextFloat` in `canBeeUse`, `nextInt(30)` in `tick`) are the bee's random.
* `Bee.tick()` (252-260) draws one bee float every tick while the bee carries
  nectar and grew fewer than 10 crops; on 5 % it spawns `1..2` falling-nectar
  particles, each of which draws two doubles from the level random in
  `spawnFluidParticle` (262-265). These are not honey writes, but the level-random
  draws sit in the same stream as the honey draw.
* `aiStep` (452-470) decrements the stay-out and locate counters and validates the
  hive every 20 ticks; `customServerAiStep` (397-... ) counts the no-nectar ticks.
* `wantsToEnterHive` (334-342): stay-out countdown zero, not pollinating, not
  stung, no target, and nectar, tiredness or `BEES_STAY_IN_HIVE`; and the hive is
  not near fire.

### 1.5 The natural nest

`BeehiveDecorator.place` (BeehiveDecorator.java:41-76) places a bee nest with
`facing=south` and the block's default `honey_level=0`, then stores
`2 + nextInt(2)` bees, each with `minTicksInHive=600` and a random
`ticks_in_hive` in `0..599`. All draws are the world-generation random.

## Paper's patches to these paths

From `reference/paper/paper-server/patches/sources`:

* `BeehiveBlockEntity.java.patch`: a Bukkit `maxBees` field (default 3, saved as
  `Bukkit.MaxEntities`); an early return from `emptyAllLivingFromHive` when the
  level is null (world-generation thread); `releaseBees(..., force)` for the
  Bukkit API; a `CreatureSpawnEvent` and the spawn positioning moved before the
  honey increment, so a refused spawn returns before it; an
  `EntityChangeBlockEvent` around the honey write; and a separate
  `BeeData.exitTickCounter`, saved nowhere, that is compared instead of
  `ticksInHive` and is put back to `minTicksInHive / 2` after a failed release
  (`cooldown-failed-beehive-releases`, whose default is on).
* `Bee.java.patch`: a chunk-loaded check in the hive lookup; a `hurtServer` that
  only stops pollinating when the hurt landed; a rolling override; an
  `EntityChangeBlockEvent` around crop growth; a null check on the saved flower in
  the pollinate tick; effect causes. No honey draw changes.
* `BeehiveBlock.java.patch`: a shear event and a drops event for the harvest, the
  advancement trigger moved after the drops, target reasons. The honey reset and
  the emergency release keep their order.
