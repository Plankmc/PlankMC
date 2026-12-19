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
  hive every 20 ticks; `customServerAiStep` counts the no-nectar ticks (Bee.java:374-397).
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

## 2. Each path compared with Plank

Plank files: `crates/plank-game/src/block_entity/beehive.rs` (the hive),
`crates/plank-game/src/entity/mob/kinds/bee.rs` and its `bee/goals.rs` (the bee),
`crates/plank-game/src/blocks/beehive.rs` (the player's harvest),
`crates/plank-worldgen/src/feature/tree/decorator.rs` (the nest).

### 2.1 The honey write and its random

* Official: `releaseOccupant`, level random, flower float then `nextInt(100)`,
  +1 or +2, capped at 5 (BeehiveBlockEntity.java:211-227).
* Plank: `release_occupant` in `beehive.rs` reads the saved flower from the hive
  and draws `next_float` from the world's level random, then
  `next_int_bounded(100) == 0` from the same random, caps with the same
  `honey + increase > 5` rule and writes the state. The nectar is cleared and the
  crop counter reset directly (`bee.has_nectar = false;
  bee.crops_grown_since_pollination = 0`) instead of through `drop_off_nectar`,
  with the same result. The bee is positioned at the front centre before it is
  added, as the official `snapTo` does.
* Verdict: matches. No difference in the draw order or in which random is used.

### 2.2 A bee entering

* Official: capacity 3; `Occupant.of`, min 2400 for `HasNectar` else 600;
  `flower_pos` taken when the hive has none or on a level `nextBoolean`
  (BeehiveBlockEntity.java:162-181, 381-390).
* Plank: `add_occupant` checks the capacity, encodes the bee, removes the same
  ignored keys, reads `HasNectar` for the minimum (the same constants) and takes
  the flower with `hive.saved_flower_pos.is_none() || level_random.next(1) != 0`
  (`LegacyRandom`'s `nextBoolean` is `next(1) != 0`). It then plays the enter
  sound, removes the bee and counts a change.
* Verdict: matches.

### 2.3 The wait and the release

* Official: `ticksInHive++ > minTicksInHive` (the old value), one attempt per
  tick, occupant removed only on a successful release; `serverTick` then draws a
  level double for the work sound while any occupant stays
  (BeehiveBlockEntity.java:255-287, 342-344).
* Plank: `tick_occupants` and `ticker` in `beehive.rs` keep the same post-
  increment comparison, the same list order, removal on success and the same
  work-sound draw from the level random. The counters are saved and reloaded
  unchanged (`m11d_be_a_reload_between_ticks_adds_no_honey`).
* Verdict: matches.

### 2.4 The bee's nectar flag

* Official: flag 8; set after more than 400 successful pollinating ticks when the
  goal stops; cleared on delivery; `setHasNectar(true)` resets the no-nectar
  counter (Bee.java:485-496, 1152-1161, 627-630).
* Plank: `BeeData::set_has_nectar` and `drop_off_nectar` in `bee.rs`, the same
  threshold and the same clear in `release_occupant`.
* Verdict: matches.

### 2.5 Crops grown

* Official: `BeeGrowCropGoal` draws from the bee's random: `nextFloat` in
  `canBeeUse` (before the nectar test), `nextInt(adjusted 30)` in `tick`, and
  counts each grown block (Bee.java:941-1000).
* Plank: `GrowCropGoal` in `goals.rs` draws from the bee random in the same order
  and with the same guards.
* Verdict: matches.

### 2.6 The falling-nectar particle

* Official: in `Bee.tick()`, while the bee carries nectar and grew fewer than 10
  crops, one bee float per tick; below 0.05, `nextInt(2) + 1` particles, each
  drawing two level doubles (Bee.java:252-265).
* Plank: no such particle, so neither the bee float nor the level doubles are
  drawn.
* Verdict: differs. It does not change the honey formula, but it consumes the
  level random in the same stream as the honey draw, so the two servers' honey
  draws are offset whenever bees carry nectar. It is a client-visible particle gap
  as well (the known-differences document already lists missing particles in
  other places).

### 2.7 The natural nest

* Official: `bee_nest` with default `honey_level=0`, `2 + nextInt(2)` bees, each
  `minTicksInHive=600`, `ticks_in_hive` in `0..599`, all from the world-generation
  random (BeehiveDecorator.java:41-76).
* Plank: `beehive` in the tree decorator writes `bee_nest[facing=south]` (honey 0),
  the same bee count, the same ticks and minimum. Its placement order over the
  spawn directions matches the official iterator order.
* Verdict: matches.

### 2.8 The player's harvest

* Official: at level 5, shears or a bottle empty the hive; without a campfire the
  nearby bees are angered and the stored ones released as an emergency, honey
  reset first; with smoke only the level resets (BeehiveBlock.java:144-214).
* Plank: `use_item_on` and `harvest` in `blocks/beehive.rs` keep the same order,
  the same anger draw (one level int per bee without a target) and the same
  emergency release with the old state.
* Verdict: matches for the honey path.

### 2.9 Paper's patches

* `exitTickCounter` (`cooldown-failed-beehive-releases`, default on): not in
  Plank. Paper compares a separate attempt counter and resets it to
  `minTicksInHive / 2` after a failed release; Plank retries every tick. A
  release fails at night, in rain or with a blocked front, so in a run with rain
  Paper can leave a nectar bee inside up to half the minimum longer than Plank,
  and Plank can deliver honey earlier. The committed hive digest is an oracle of
  the official server (a failed case with a zero minimum releases on the same
  tick in both), and adding the back-off changes the `night_day` case by one
  tick, so it cannot be added without changing the oracle: reported, not changed.
* Bukkit `maxBees` and the plugin events (`CreatureSpawnEvent`,
  `EntityChangeBlockEvent`): Plank has no plugin API; the capacity stays 3 and
  the honey write is unconditional. Not a honey difference for a server without
  plugins.
* Paper's chunk-loaded check in the hive lookup: Plank reads the block state of
  an unloaded position as air, which only matters when the hive is outside the
  loaded area.

### 2.10 The flower search (found by this audit)

* Official: `BeePollinateGoal.findNearbyFlower` streams
  `BlockPos.withinBoxByManhattanDistance(beePos, 5)` (Bee.java:1228-1244): every
  position with each axis within five (the whole 11x11x11 box), in Manhattan-depth
  order (depth ascending, then x, then y, the positive z before its mirror;
  BlockPos.java:285-...), filtered to attracting blocks, and the first whose path
  reaches is taken.
* Plank: `find_nearby_flower` in `goals.rs` collected only positions with a
  Manhattan distance of at most five (a diamond of 515 positions instead of the
  1331 of the box) and sorted them by squared Euclidean distance.
* Verdict: differs in both the set and the order. Fixed in the commit that adds
  `box_by_manhattan_distance`, with two tests:
  `m11d_be_flower_search_scans_the_whole_box` (a flower at Manhattan 10 is
  found) and `m11d_be_flower_search_follows_the_manhattan_order` (a farther but
  earlier-visited flower is chosen over a nearer one).

## 3. The farm observation: what can differ

The farm scenario (`crates/plank-worldlab/scenarios/mobs/farm.txt`) places one
`bee_nest[facing=north,honey_level=0]` in a 9x9 flower field and summons three
bees, then runs 300 s (6000 ticks) from time 6000 and reads the nest's full block
state every 5 s. A few Plank runs ended at `honey_level=5` while the official
runs stayed lower.

* **The metric sits near its ceiling.** A delivery needs a full cycle: find a
  flower, pollinate for at least 400 ticks, return, enter, stay 2400 ticks, leave.
  A bee therefore delivers at most about twice in 6000 ticks, and three bees at
  most about six times. Starting from 0, reaching 5 needs five deliveries (four
  with one 1-in-100 +2). Whether a run reaches 5 is decided by a few ticks of
  timing, not by a large behavioural gap.
* **It is not a judged difference.** The mob comparator tests a scalar's mean
  over the runs with three pooled standard deviations plus a floor
  (`mobs.rs`, `compare_metrics`). A `states` count is 0 or 1 per run and uses
  `count_floor` (2), so even 10/10 against 0/10 could not be flagged; 2/10
  against 0/10 gives Fisher p = 1. The line is a note.
* **The bee randoms are not shared.** Each official entity owns its own
  `RandomSource` (Entity.java:254, created independently per entity), while
  Plank has one level entity random for every entity draw (design D3/D12). The
  honey increment itself uses the level random, but the timing of every delivery
  is decided by the bee randoms, so per-run equality of the honey level is not
  attainable by construction.
* **The differences found can only move it slightly.** Paper's failed-release
  back-off can make Paper later after rain or night (Plank earlier). The missing
  nectar particle shifts the level-random sequence without a direction. The
  flower-search bug (fixed here) changed which flower is chosen and how quickly a
  flower is found, which moves the delivery times too. None of them makes Plank
  systematically faster in a way that would explain 2/10 against lower without
  more samples.

### The measurement proposed

* **Statistics.** Give the honey level a judged metric instead of a raw 0/1 state
  count: record the nest's honey level per snapshot and compare the pooled
  distribution with the KS test the comparator already applies to distributions,
  or raise the scenario to 30 runs so a presence test on "reached 5" has power.
  The current `states` scalar cannot fail, so it cannot answer the question.
* **A deterministic hive scenario.** A hive-only world-lab scenario (a nest with
  scripted occupants, day/night and rain toggles, no bees) where the honey level
  after N ticks must be equal in every run would pin the increment, the 1-in-100
  draw, the 2400/600 waits and the save/reload path exactly, leaving the bee
  behaviour to the statistical tests.
* **Both versions.** The honey paths are identical between 26.3 and 26.4, so a
  farm difference between the versions comes from the bee AI or the randoms,
  not from the hive; running the same scenario on both versions separates them.

### Tests for this audit

* `m11d_be_flower_search_scans_the_whole_box` and
  `m11d_be_flower_search_follows_the_manhattan_order`: red before the fix
  (the flower at Manhattan 10 was not found; the nearer flower was taken over the
  earlier-visited one), green after.
* `m11d_be_a_reload_between_ticks_adds_no_honey`: green from the start (a reload
  keeps the counters; the honey grows once).
* `m11d_be_hive_digest_matches_the_oracle` stays green after the fix.
