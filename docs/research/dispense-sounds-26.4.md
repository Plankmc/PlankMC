# Dispense sounds in 26.4

Package: dispense sounds (26.4). Sources read: `DispenseBehavior`, `ShootProjectileDispenseBehavior`,
`SpawnTNTDispenseBehavior`, `EquipChestBehavior`, `IgniteDispenseBehavior`, `FillBottleDispenseBehavior`,
`FillBucketDispenseBehavior`, `ConvertToMudDispenseBehavior`, `ShearDispenseBehavior`,
`GrowPlantDispenseBehavior`, `PlaceArmorStandDispenseBehavior`, `OminousItemSpawner`, `DispenseBehaviors`
(the data) and `Items` in `reference/vanilla-src-26.4`; the 26.3 classes in `reference/vanilla-src`
(`DispenseItemBehavior`, `DefaultDispenseItemBehavior`, `ProjectileDispenseBehavior`,
`ShearsDispenseItemBehavior`, `FlintAndSteelDispenseItemBehavior`, `OptionalDispenseItemBehavior`,
`OminousItemSpawner`).

## The frame

* 26.3 has a static behaviour map. After `execute`, `DefaultDispenseItemBehavior.dispense` sends the
  click (`1000`, `1001` for a failed optional behaviour, or a behaviour's own event), then the smoke
  `2000` with the facing as data. Projectiles override the click with `1002`, `1004`, `1018` or `1051`.
* 26.4 has data-driven behaviours (a `dispense_behavior` component naming a registry list). After
  `execute` it sends the smoke `2000` first, then the success sound (the click `1000` by default, or
  the behaviour's own sound) or the failed click `1001`. A behaviour that fails without stopping runs
  the next behaviour of its list (usually the drop), whose success then gives `2000` and `1000`.
* A `playSound` sends the packet with a seed drawn from `Level.soundSeedGenerator`, a random source of
  its own (never the level random). Plank models it as the application's sound seed source
  (`WorldEvent::Sound`/`EntityEvent::Sound` get their seed at dispatch); it is random on both sides
  and the differentials normalise it, so no level random draw belongs to it.
* A task order note: the order of the 26.4 projectile packets is entity, smoke `2000`, sound.
  `DispenseBehavior.dispense` calls `playAnimation` before `playSuccessSound`; I followed the
  official code. Position of the launch sound: the centre of the dispenser block moved 0.5 towards
  its facing (not the projectile's dispense position).

## Per behaviour

### Shoot projectile (13 items)

* 26.3: spawn the projectile; level event `1002` at the dispenser (data 0), `1004` for a firework,
  `1018` for a fire charge, `1051` for a wind charge; then `2000` (data = facing). No sound packet.
  Level random: fire and wind charges draw their construction direction first (three
  `triangle(step, 0.11485)`), elsewhere none; the entity random draws the UUID, the firework's
  constructor values and the shot spread.
* 26.4: spawn the projectile; `2000`; then a sound at the centre + 0.5 facing, source BLOCKS:
  * default (`block.dispenser.launch`), volume 1.0, pitch 1.2: arrow, tipped and spectral arrows,
    snowball, ice ball, the three eggs, experience bottle, splash and lingering potions;
  * fire charge: `entity.blaze.shoot`, volume 2.0, pitch trapezoid 0.8–1.2 with plateau 0
    (two `nextFloat` draws);
  * firework rocket: `entity.firework_rocket.shoot`, 1.0, 1.2;
  * wind charge: `entity.wind_charge.throw`, 0.5, pitch uniform 0.33333334–0.5 (one draw).
  Volume is sampled before pitch; a constant provider draws nothing. The construction draws above
  are unchanged, and the sound pulls after the shot.

### Spawn TNT

* 26.3: `entity.tnt.primed` at the TNT (BLOCKS, 1.0, 1.0) while executing; then `1000`, `2000`.
* 26.4: the same primed sound; then `2000`, `1000`. With `tnt_explodes` off: no sound, `2000`,
  `1001`.

### Equip chest (chested horse)

* 26.3: no extra sound; success `1000` then `2000`, failure `1001` then `2000`.
* 26.4: on an equip, `entity.donkey.chest` (mule: `entity.mule.chest`, llama:
  `entity.llama.chest`) at the front block's centre, BLOCKS, volume 1.0, pitch
  `1.0 + (nextFloat − nextFloat) × 0.2` (two level draws); then `2000`, `1000`. With no horse it
  falls through to the drop (`2000`, `1000`). Plank's dispenser does not equip chests yet (the
  chest is dropped in both versions), so the extra sound has no place; the ordering change applies.

### Ignite (flint and steel)

* 26.3: no extra sound (TNT priming keeps its own); success `1000` then `2000`, failure `1001`
  then `2000`.
* 26.4: success: `2000`, then `item.flintandsteel.use` at the target's centre, BLOCKS, volume
  1.0, pitch `0.8 + nextFloat × 0.4` (one level draw); failure: `2000`, `1001`.

### Fill bottle

* 26.3: no extra sound; success `1000` then `2000`, failure (drop) `1001` then `2000`.
* 26.4: success: `2000`, then `item.bottle.fill` at the centre + 0.5 facing, BLOCKS, 1.0/1.0;
  failure: drop, `2000`, `1000`.

### Fill bucket (empty bucket picking up)

* 26.3: no pickup sound; success `1000` then `2000`, failure drop then `1000`, `2000`.
* 26.4: the block's pickup sound at the target block's centre (BLOCKS, 1.0/1.0) while executing:
  `item.bucket.fill`, `item.bucket.fill_lava` or `item.bucket.fill_powder_snow`; then `2000`,
  `1000`. Failure: drop, `2000`, `1000`.

### Convert to mud (water bottle)

* 26.3: five splash particle draws (two doubles each), `item.bottle.empty` at the dispenser's
  centre (BLOCKS, 1.0/1.0) while executing; then `1000`, `2000`. Anything else is a nested default
  dispense (drop, `1000`, `2000`) followed by the outer `1000`, `2000`.
* 26.4: the same draws and sound; then `2000`, `1000`. Anything else: drop, `2000`, `1000`.

### Shear

* 26.3: a full beehive plays `block.beehive.shear` at the hive and drops the honeycomb while
  executing; success `1000` then `2000`, failure `1001` then `2000`.
* 26.4: the same shear sound and drop; success `2000` then `1000`, failure `2000` then `1001`.

### Grow plant (bone meal)

* 26.3: the growth and level event `1505` (data 15) at the target while executing; success `1000`
  then `2000`, failure `1001` then `2000`.
* 26.4: the growth and `1505`; success `2000` then `1000`, failure `2000` then `1001`.

### Place armor stand

* 26.3: no place sound; `1000` then `2000`.
* 26.4: `entity.armor_stand.place` at the stand (the front block's bottom centre), BLOCKS,
  0.75/0.8, while executing; then `2000`, `1000`.

### Ominous item spawner

* 26.3: the item's override dispense level event at the block position (`1004` firework, `1018`
  fire charge, `1051` wind charge; none for the others), before the projectile.
* 26.4: no level event. Only an explicitly configured sound plays, at the item's exact position,
  source NEUTRAL (the entity's default), volume sampled then pitch from the ENTITY random
  (fire charge: two draws, wind charge: one, firework: none; arrow, snowball, egg, potion: no
  sound at all), before the projectile is made. Then `3021` after the spawn, as in 26.3.

## Not modelled

* The chest equip on a chested horse (the sound only exists on a successful equip; Plank drops
  the chest in a dispenser in both versions).
* Shearing an entity (the dispenser has no entity shear hook); the beehive path is modelled.
* Equipping a mob or a stand's slot from the data-driven `EquipDispenseBehavior` beyond the
  existing saddle, harness and stand rows.
