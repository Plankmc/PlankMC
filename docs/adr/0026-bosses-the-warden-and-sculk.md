# ADR 0026: Bosses, the warden and sculk

- Status: Accepted (2026-12-10)
- Amends: [ADR 0019](0019-growth-fire-and-ticking-block-entities.md) (the sculk family and the
  creaking heart tick), [ADR 0020](0020-entities-living-and-damage.md) (an entity can have child
  hitboxes), [ADR 0022](0022-plugin-hooks-and-events.md) (the events of M11c2 are catalogued and
  two spawn reasons are added) and [ADR 0023](0023-mobs-ai-and-pathfinding.md) (the brain
  library gains the breeze's and the warden's)

## Context

M11a built the mob core and six reference mobs, M11b made the world spawn and despawn them and
M11c1 added the rest of the hostile kinds and lightning, but the end still had no dragon, the
nether no wither, and the deep dark was a set of block states with no ears: there was no game
event system, so no sculk sensor could hear a step and no warden could exist. M11c2 closes M11's second half: the ender dragon and its fight, the
wither, the breeze, the creaking with its heart, the warden and the sculk family, on a new game
event system with vibration listeners. Four facts shape the design:

- **A new global system.** Game events are posted from dozens of systems and heard by a few
  listeners; the cost must be nothing when nobody listens, and the delivery order (sections,
  distance, tie-breaks) decides when a sensor fires.
- **The bosses are not ordinary mobs.** The dragon flies by phases over its own node graph and
  never runs the living tick; it is the only multipart entity; the fight is saved data of the end
  level owned by the application; the dragon and the wither each own a boss bar.
- **The deep dark is exact randomness.** A sculk cursor's spread draws in a fixed order per
  step; one wrong draw desyncs the digest. The warden's anger table, sniff and roar follow the
  same rule.
- **Three kinds of oracle.** The official jar pins constructors, spawn rules and single-mob
  traces; the system digests pin the dispatcher, the spread, the anger and the fight; Paper
  pins the emergent behaviour, and the world lab judges it.

## Decision

### Game events and the emission audit (decisions B2, B3)

`world/game_event/` holds the registry of vanilla's 61 game events by `minecraft:game_event`
id, with their notification radius and vibration frequency (both are Java constants the data
generator does not export, so they are a table checked against the generated registry and the
tag tables), and the tag sets (`vibrations`, `ignore_vibrations_sneaking`,
`warden_can_listen`, `allay_can_listen`, `shrieker_can_listen`). A listener is a key of
(dimension, owner): the per-level section index stores only `{key, position, range,
delivery_mode}` and the listener's own state (the vibration data, the catalyst's cursors)
lives in the owner's record, a block entity or a mob, so it saves and loads with the owner and
the domain keeps no shared mutable object graph. The dispatcher walks the sections of the
event's radius in vanilla's order (chunk X, chunk Z, section Y), hands `Unspecified` listeners
their event immediately and stable-sorts `ByDistance` ones by squared distance. `post_game_event`
returns at once, without allocating, when the level has no listener.

The vibration system keeps the selector rules (a candidate replaces the stored signal only on
the same tick, then by smaller distance, then by higher frequency), the travel time
`floor(distance)`, the acceptance gates (listenable tag, spectator, sneaking with the ignore
tag, dampening block) and the wool occlusion test (six nudged ray lines; blocked when every one
meets an occluding block). Emitters call `post_game_event` with vanilla's event, origin and
context; GX audited every `gameEvent(` call site of the vanilla sources in systems Plank has
(261 matches, a table in the research note) and added one call per site without moving any
random draw. The sites of systems Plank does not have, and the sites left out, are listed in
[known differences](../known-differences.md). The sculk shrieker asks a `ShriekWarden` trait to
summon a warden; the game crate ships a no-op and the warden package installs the real one on
the world context.

### Boss bars (decision B4)

`entity/boss_bar.rs` is the domain half of `ServerBossEvent`: name, progress, colour, overlay,
the three flags and the tracked players, with vanilla's operations (add, remove, progress,
name, style, properties) queued one per player at the time of the setter call, which is
vanilla's immediate broadcast order. The bar is never saved: the owner's record keeps
`CustomName`/`Invulnerable` and the bar is rebuilt. The application's `game/boss.rs` drains the
operations into `boss_event` packets and resolves a player id to its connection; the owner
decides the viewer set each tick (192 blocks for the wither, the players of the end within 192
blocks of `(0, 128, 0)` for the dragon, refreshed every 20 ticks). The `/bossbar` command stays
out.

### Multipart entities (decision B5)

`entity/multipart.rs` holds a fixed list of up to eight child hitboxes. A part gets an entity id
reserved after its parent's, is filed in the entity store's index under its own id but resolves
to the parent, and carries its own position, old position and box. Vanilla tracks, saves and
ticks only the parent (the client derives the parts), so no part is ever sent or saved. A hit on
a part is routed to the parent with the part's rule (the dragon: head and neck keep the damage,
every other part takes a quarter plus one) before the living damage pipeline, so the parent's
invulnerability, effects and death run once. Only the ender dragon is multipart.

### Species and the C2 dispatch

Every new kind has one `Species` arm with its record in `entity/mob/kinds/<kind>.rs` (the
dragon in its own directory) and its NBT keys. `kinds/mod.rs` gains a second shared arm,
`Which::C2`, for the breeze, the creaking and the warden, beside M11c1's `C1`; one macro table
dispatches every hook (AI step, hurt, sounds, save, spawn, interaction) to the kind files. The
wither joined `C1` (it is an ordinary mob with goals) and the dragon is special-cased outside
the enum, because its whole tick differs (no `LivingEntity.aiStep`, its own movement and parts).
Two packages first built their own C2 enum; the lead merged them into the one table.

### The bosses (WS, BR, CK, DE, DF)

- **The wither** (`kinds/wither.rs`, `blocks/wither_build.rs`): the soul sand or soul soil T
  with three wither skeleton skulls is recognised on skull placement in both axes and cleared
  without drops; the wither spawns with a 220-tick charge (health a third, healing 10 every ten
  ticks, an explosion of power 7 at the end), then three heads with their own targets shoot
  black skulls (blue when a head's roll says so), it is immune to arrows and wind charges at
  half health, breaks blocks around it on a 20-tick timer, and drops a nether star. Its boss
  bar is purple with the darkened sky.
- **The breeze** (`kinds/breeze.rs`, `breeze_ai.rs`): a brain mob of the trial chambers with the
  idle slide, the charge-and-shoot of a breeze wind charge (difficulty-scaled inaccuracy), the
  long jump and the shoot-when-stuck behaviours, and the deflection of other projectiles.
- **The creaking and its heart** (`kinds/creaking.rs`, `blocks/creaking_heart.rs`,
  `block_entity/creaking_heart.rs`): the creaking freezes while an attackable player looks at
  it, activates within 12 blocks, tears down with its protector, and is invulnerable while the
  heart at its home protects it; the heart has axis, state and natural flags, spawns one
  creaking by vanilla's rules, spreads resin when it is hurt, and reads out its creaking's
  distance to a comparator (decision B8: no new gamerule).
- **The ender dragon** (`kinds/ender_dragon/`): eight parts, eleven phases in their own files,
  the 24-node flight graph with its own A* and vanilla's heap rules, the 64-sample flight history,
  the crystal heal, the sitting rules, the 200-tick death with 12000 experience on the first
  kill and 500 later, and its pink boss bar (the design said purple; the reference wins).
- **The dragon fight** (app `game/end/{rs,fight.rs}`): one `EndFight` per end level, the saved
  `ender_dragon_fight` state read and written live, and the M12 arena scan as its lazy start
  (decision B6; it still waits for the 17 by 17 chunk square). It counts the crystals of the
  spikes, runs the five-stage respawn ritual from four placed crystals, activates the exit
  portal, spawns the egg on the first kill and the next gateway from the shuffled list. The
  dragon's death reaches the fight as an `EndFightEvent` because the entity lives in the game
  crate and the fight in the application.

### The sculk family and the warden (SC, WD)

- **Sculk** (`blocks/sculk/*`, `block_entity/sculk.rs`): the sensor (radius 8, calibrated 16)
  and the calibrated sensor's back-signal filter, the shrieker (radius 8, warning levels on the
  player's `warden_spawn_tracker` as vanilla, the 90-tick shriek), the catalyst (radius 8,
  `entity_die`, takes the death's experience into charge cursors) and the spreader with its
  charge cursors (max 32, charge 1000, distance 1024, growth radius 24) whose draw order is
  reproduced step by step, plus the sculk and vein blocks and the vanilla experience values
  (decision B10, which closes the M10 note).
- **The warden** (`kinds/warden.rs`, `warden_ai.rs`, `warden_anger.rs`, `warden_sensors.rs`): the
  record with its anger table (cap 150 per suspect, decay 1 per anger tick), the vibration
  listener (radius 16, the warden tag, 40-tick cooldown), the brain with emerge, dig, roar,
  sniff, investigate and fight activities, the sonic boom (10 damage, bypassing armour), the
  darkness pulse every 120 ticks, the melee, and the summon from a shrieker at warning 4. It has
  no natural spawn entry. Constants follow Paper (decision B7); the darkness pulse is tested
  for timing only.

### Hooks (decision B9)

No new hook is wired in M11c2. The spawn reasons `BuildWither` (a wither skull pattern) and
`Triggered` (a shrieker's warden, which emerges) join `entity.spawn`. The Paper events of the
package (the generic game event, the block game-event receive, the warden anger change, the
sculk bloom, the dragon phase change and egg form) are catalogued in the
[hooks document](../plugin-hooks.md) for the package that exposes the API.

### Verification

- **Official-jar oracle digests**: `mobdata_c2`, `spawn_c2` and `trace_c2` pin the five kinds'
  constructor data, spawn rules and single-mob traces (a breeze brain, a watched and an
  unwatched creaking, a warden hearing one vibration, a wither charge-up and 400 ticks of a
  dragon in its holding pattern). The system digests `vibration`, `sculk`, `warden_anger` and
  `fight` pin the dispatcher's listeners, the spread after a kill near a catalyst, the anger
  updates and target pick, and the respawn ritual with the first and later kill outputs. Two
  independent runs of each produced identical canonical hashes.
- **Paper differentials**: `differential_bosses` compares the wither build, a breeze chamber, a
  creaking heart and the start of the dragon fight against a throwaway Paper; `differential_sculk`
  compares a sensor on scripted vibrations, a shrieker summoning its warden and a catalyst's
  spread after a zombie death. `bosses_e2e` checks the `boss_event` packets of a built wither
  and of a dragon fight a real bot player finishes.
- **World lab**: the three new mobs scenarios (`dragon_fight`, `deep_dark`, `wither_build`) and
  the twelve existing ones all judged EQUAL, the `dragon_fight` rerun after the FX fix included.

## Consequences

- An ordinary survival session can fight and re-summon the ender dragon, leave through the
  activated exit portal, collect the egg and use the gateways; build and fight the wither; meet
  the breeze and the creaking; and walk into a deep dark that hears it and sends the warden.
- The known differences are folded into [known differences](../known-differences.md). The
  larger ones: the game events GX did not emit yet (movement events, several mob interaction
  sites, player equip, waxing, pistons); the end crystals stay static (no beam or fire tick,
  no self-damage to the dragon when one is destroyed, no explosion damage to them, so the
  ritual removes a spike crystal explicitly); the dragon's breath cloud and fireball are not
  entities; the nether star's extended lifetime and a blue skull's per-block resistance cap; the
  warden's team test, explosion immunity while digging and shield-disable time; the creaking's
  collider-clip gaze, hurt knockback while frozen and unset path maluses; the breeze's
  deflection point and a player target's head yaw; the sculk listener registering one tick late;
  and the absent `/bossbar` command, allays and villagers.
- Paper's configuration stays named constants; the sculk and warden constants follow Paper's
  values.

## Lessons

- Review the design, not only the tests: the first game event registry kept listeners behind a
  shared lock; it was sent back and rewritten as keys in the section index with each listener's
  state in its owner's record.
- A shared dispatch arm is a merge point. Two packages each grew their own C2 enum; one table
  agreed at the seam would have saved the merge.
- The system digests earned their keep: the warden anger digest caught a target pick that did
  not sort the suspects by anger first.
- Exact draw order is proved by an oracle, not intuition: the sculk spread and the dragon's
  phases were written against their digests.
- Some behaviour belongs to no package: the shrieker-to-warden summon and the shrieker's
  darkness were only complete in the lead's final wiring pass.
