# ADR 0020: Entities, living players and damage

- Status: Accepted (2026-11-23)
- Amends: [ADR 0010](0010-entities-and-poi.md) (the simulated kinds widen from items to
  experience orbs, falling blocks and primed TNT; static kinds are decoded for pairing but still
  written back byte for byte) and [ADR 0017](0017-scheduled-ticks-and-tick-phases.md) (new steps
  6a″ and 6b″, the entity phase in 6b, entity outbox drains after 5c and 6b′, and the Spigot TNT
  counter reset)

## Context

Until M9b the only simulated entity was the dropped item, kept by the application with
simplified physics, and players were application state with three hard-coded attributes and no
health. M10 (design D1) brings the entity core and the survival player: the data probe extended
to attributes, entity types, synched-data layouts, effects, potions and block movement values;
the attribute system; living state and the damage pipeline; every vanilla status effect; food,
item use and cooldowns; death and respawn; the entity store and spatial index; `Entity.move` with
block contact effects and fluids; item entities in full, experience orbs, falling blocks, primed
TNT and explosions; entity-triggered redstone and the blocks that move entities; melee combat
with a data-driven enchantment-effect evaluator; frames, paintings, armor stands, vehicles, end
crystals and leash knots shown as stored; and the player movement physics the roadmap promised.
Projectiles, shields, the mace and spears follow in M10b on the same core; vehicles, lightning,
fishing and mobs come later.

Four things shape the design:

- **Order is behaviour.** Which item absorbs which, which hopper pulls first, which entities an
  explosion or a sweep reaches, how many entities press a plate: all follow the iteration order of
  Moonrise's entity sections, and Paper's packets follow the order in which its phases run.
- **Paper's trackers run on the wall clock.** Spike S1 showed that Paper's entity trackers run in
  every server tick, frozen or not, each entity on its own update slot, so a frozen step's
  movement packets cannot be compared line by line.
- **Players are never frozen.** `/tick freeze` freezes every entity except players, so living and
  combat behaviour runs at real time on both servers and is compared as sequences of observed
  values.
- **Paper differs from vanilla where a client can see it**: the explosion tick's order, the death
  order, a lone `max_health` attribute snapshot on every health change, a duplicate `set_health`
  on food decrements, equipment detection at packet time, the attack sound fan-out, a shared
  entity random, hash orders for attributes and effects (spikes S2, S9–S11, S14, S16, S17, S19).

## Decision

### Randomness and comparison modes (design D3)

One **entity random** per level (`WorldContext.entity_random`, a `java.util.Random` port, seeded
only in process tests) serves every entity draw, as in Paper: item yaw and bob offset, merge
push-out, splash pitch, orb motion, the TNT launch angle, anvil chipping, voice pitch, the
knockback fallback direction, Respiration, cramming, eating particles, Unbreaking. The **level
random** keeps explosions (ray power, the block shuffle), chain-TNT fuses, orb merge groups,
block-experience samples, the player's fire ignition grace, item-use sounds and sound seeds.
Entity UUIDs are version 4 from the operating system's random, never drawn from the entity
random. Suites compare in three modes: exact (summoned entities with exact motion, damage
numbers, food and effect timelines), structural (values from a random stripped) and statistical
(crater sizes, the chain fuse histogram, the anvil chip rate, drop counts with decay) against the
analytic expectation or the other server's distribution.

### The entity store in the domain (D5)

`plank_game::entity::store::EntityStore` lives in `WorldContext` beside the block-entity store,
so every phase holding a `BlockWorld` can query and change entities with no new seam. A record is
`Entity { base: EntityBase, kind: EntityKind }`: the common state every entity has, and one of
`Item`, `ExperienceOrb`, `FallingBlock`, `PrimedTnt` or `Static` (M10b adds projectile kinds, M11
mobs). Ids come from the application's allocator, shared with players. Players are not records:
the rules see them as `PlayerFacts` (entity id, feet, box, eyes, game mode, alive, sneaking,
flying, spectator, on ground) and in the index as player proxies. Side effects go to an
`EntityEvents` outbox in `WorldEvents` (spawns with their pairing data, removals with a reason,
dirty data, motion and position syncs, pickups, entity events, sounds, level events, transient
blocks, explosions, teleports) together with `PlayerHurt`, `PlayerPush` and `PlayerIgnite`
requests that the application applies in order during the drain.

### Spatial index and query order (D6)

Per chunk and per section, an insertion-ordered list with order-preserving removal. A query walks
the candidate chunks from `(floor(minX) − 2) >> 4` to `(floor(maxX) + 2) >> 4` (and the same for
Z) by 32 × 32-chunk region (Z, then X), then chunk Z, then chunk X, only chunks at FULL or later,
sections from `floor(minY − 4) >> 4` to `floor(maxY) >> 4` upwards, insertion order inside a
section, then the exact box test and the predicate. Player proxies (`IndexEntry::Player`) are
filed at join and moved when an accepted move changes their section, so every "first match" rule
sees players in Moonrise's order. A brute-force model checks random boxes across region borders.

### Tick list, visibility and activation range (D7, amended after S4 and S8)

The tick list is an ordered set: an entity is appended when it becomes ticking and removed in
place when it stops. Visibility (hidden, tracked, ticking) follows the chunk's level, pushed by
the application's chunk manager. An entity that moves out of the entity-ticking area stops in the
loaded ring with its motion kept, stays tracked and is saved in the chunk of its current position
(S8); only a move of more than about 16 blocks in one tick can reach a chunk with no loaded
slices, which makes it hidden until that chunk loads or is saved. `/tick freeze` skips every
non-player entity's tick; trackers keep running.

Paper's activation range is ported exactly (`entity::activation`): per player and activation
type a box inflated by the type's range on the lateral axes, tested per axis (S4), refreshed
every tick; the 200-tick first-tick immunity and the periodic wake-ups; an inactive item runs one
full tick when `(tick_count + id) % 4 == 0` and only its timers otherwise, an inactive orb does
not move, primed TNT and falling blocks are never throttled, and pistons keep the entities they
move active for 20 ticks.

### Phase placement and tracker timing (D8, D47, confirmed and amended after S1)

- The **entity phase** replaces M7's item tick at its place in step 6b (vanilla runs entities
  after block events and before block entities): every player's `commonTick` part (the
  invulnerability and hurt cooldown countdowns), then the store's lifecycle, activation and the
  tick list in order with each kind's tick and block effects, then drain 2b. An entity loaded
  before a player's join therefore ticks before that player's countdowns: a known difference.
- The **player living tick** is a new step **6b″** after the block-entity tickers, in connection
  order (vanilla's connection tick after the levels): the living tick, food, `set_health`,
  `set_experience`, and the player's touch of items and orbs. Pickup moved there; Paper runs it in
  frozen ticks too (S6).
- The **non-player entity trackers** run in a new step **6a″**, right after the chunk broadcast
  and before block events (vanilla's `ChunkMap.tick`), in every tick including frozen ones, each
  entity on its update slot counted from its pairing. The first update after pairing is a
  position sync at the spawn position, and items resend their stack with it. The player tracker
  stays at 6b.
- Spawns pair at once inside the spawning tick. The entity outbox is also drained after the
  scheduled and random ticks (so a falling block pairs before the broadcast sends the cell it
  left) and after the block-entity tickers (hopper pulls); Spigot's TNT-per-tick counter resets
  after 6b′. Packet-driven work (attack, interact, fall damage, item-use release, respawn,
  commands) runs when the packet is handled, between ticks.

Suites compare a frozen step's event lines (spawns, removals, pickups, explosions, transient
blocks, teleports, entity events, sounds, block lines) and compare positions and motion through
NBT snapshots or saved state, never movement packets line by line.

### Persistence (D9, amended after S7 and S8)

Each simulated kind encodes vanilla's key set in vanilla's order (the common keys, then the
kind's) and keeps the unknown keys of a loaded entity (Paper's `Paper.SpawnReason`,
`Paper.Origin`, `Paper.OriginWorld`, `Bukkit.updateLevel`, `Spigot.ticksLived`, the world UUID
halves, `Paper.ExpData` on orbs). Static kinds and every unknown type stay opaque compounds in
disk order, written back byte for byte unless changed; passenger stacks of opaque roots stay
opaque as a whole; types that never serialise (players, lightning) are never saved. 26.3 stores a
falling block's and a primed TNT's block state as a block state string. Paper writes keys in hash
order; suites compare saved keys as sets. This widens ADR 0010's "simulated" to items, orbs,
falling blocks and primed TNT; its slot life cycle is unchanged.

### Attributes (D21, amended after S19, S17 and S16)

`plank_game::attribute` holds the definitions from the probe (default, range, syncable,
sentiment) and an `AttributeMap` with the instances of the entity type's default supplier,
modifiers by id with vanilla's three operations in order, clamping, permanent and transient
modifiers, and a dirty set. Modifiers come from equipment (`attribute_modifiers` per slot group,
swapped when equipment changes, at packet time after `set_carried_item`, drops and attacks as
Paper does), enchantment `attributes` effects, sprinting, the creative range modifiers, effects
and freezing. Dirty syncable attributes are sent in `update_attributes` at the next tracker pass
in `minecraft:attribute` registry order; Paper's order is a hash order that changes per start, so
suites compare each packet's attributes as a set. The saved `attributes` keep a loaded file's
order. `/attribute` is the test lever.

### Living state (D22)

`plank_game::living::LivingState` holds health, absorption, the hurt cooldown (20 on a full
hit, the half window above 10), hurt and death time, the last damage source and its tick, kill
credit, the combat tracker (with Paper's entry cap), attributes, effects, food, item use,
cooldowns and experience. The player file's living keys leave the raw document and are owned by
these codecs. The rules are pure domain over a `LivingCtx` port (the entity id, the level for
rules, difficulty, the entity random and block reads, equipment, abilities) and write a
`LivingEvents` outbox; the application owns the players' `LivingState`, and M11's mobs will keep
theirs in the store.

### The damage pipeline (D23, confirmed and amended after S21, S9 and S12)

`living::damage::hurt` follows Paper's form. Gates: base invulnerability (unless the source
bypasses it or the player is creative), fire immunity for fire sources, fall immunity, equipped
`damage_immunity` effects, the client-not-loaded window after join and respawn (ending at
`player_loaded` or after 60 ticks), the damage-type game rules, Paper's player cramming
immunity, `pvp` for player causes, difficulty scaling (a 0 result refuses). Then the dead check,
fire resistance, the shield step (always 0 blocked until M10b), freezing × 5 and helmet × 0.75
with the helmet's durability, the cooldown branch (refused when not above the last hurt inside
the half window, else the difference, which sends no `damage_event`, animation or sound); armor
and toughness with Breach, resistance, enchantment protection capped at 20, absorption, exhaustion
by type, the combat record, the health change, kill credit; `damage_event` on a full hit,
knockback and `hurt_animation` only for sources with an entity (generic, positioned and
environmental hurts restore the motion instead), death or the hurt sound. Domain rules that hurt
a player push `PlayerHurt`; the application runs the pipeline for it during the drain, in event
order. `/damage`, `/kill`, contact damage and the melee resolver use the same entry.

### The player living tick and `set_health` (D33, amended after S10, S16 and S21)

Step 6b″ runs, per player in connection order: the player tick head, the living base tick
(enchantment tick effects, the eye's fluid, burning, the void, suffocation, the world border, air,
location-changed effects, hurt and death time), the effects, the item-use update, the combat
recheck every 20 ticks, the AI step (peaceful regeneration, fall resets, the contact and fluid
passes over the move segments the accepted packets recorded, freezing, pushing), the touch of
items and orbs, the attack-strength ticker, cooldowns; then the food tick, then `set_health` when
health, food or "saturation is zero" changed since the last send (sentinels force one after join
and respawn), then `set_experience`. Paper's extra `update_attributes` is a lone `max_health`
snapshot to the player only, sent at the change inside the hurt or heal call (before
`damage_event` for a hurt), even when the health does not change; trackers never see it. Join
sends health, food, attributes and effects from the loaded state.

### The enchantment-effect evaluator (D34)

`plank_game::enchant` decodes every enchantment from the registry data: value effects (`add`,
`multiply`, `set`, `remove_binomial`, `exponential`, `all_of`) with level-based values (`linear`,
`fraction`, `lookup`, `clamped`, `levels_squared`, `exponent`, constants), requirements evaluated
by the loot-condition engine (which gains `entity_properties`, `damage_source_properties`,
`random_chance`, `enchantment_active_check`, `match_tool` and location checks), and the effect
components M10 uses: `damage`, `damage_protection`, `damage_immunity`, `knockback`,
`armor_effectiveness`, `attributes`, `post_attack` (Fire Aspect, Thorns), `item_damage` (Unbreaking
moved onto the engine with the same rates), `repair_with_xp` (Mending), `location_changed`
(Frost Walker's disk, Soul Speed), `tick`, `prevent_equipment_drop` (Vanishing) and
`prevent_armor_change` (Binding). Projectile, crossbow and trident effects are parsed for M10b;
`run_function` and `summon_entity` do nothing. Enchantments iterate in registry order (Paper:
hash order).

### Module layout (D45)

```
plank-game  attribute/{mod,definitions,map,equipment,player}.rs
            enchant/{mod,registry,value,effects,condition,location}.rs
            entity/{mod,store,index,events,nbt,types,data,activation}.rs
            entity/physics/{mod,movement,collide,shapes,support,inside,fluid}.rs
            entity/{item,orb,falling_block,tnt,static_entity,push_up}.rs
            living/{mod,state,damage,knockback,combat_tracker,death_message,tick,experience,
              food,respawn}.rs   living/effects/{mod,instance,behaviour}.rs
            combat/{mod,strength,attack,sweep}.rs   world/explosion.rs   award.rs
            inventory/{use_state,cooldowns}.rs   interaction/consume.rs   fluids/flow.rs
            blocks/{contact,falling,tnt,cake,respawn_anchor,bed_spawn,dripleaf}.rs
            redstone/{plate,tripwire,ore}.rs   piston/entities.rs   util/java_random.rs
plank-app   game/entities/{mod,item,orb,falling,explosion,static_view,summon,drops}.rs
            game/tracking/{mod,player,generic,attributes,swing}.rs
            game/player/{living,fall,using,experience,death,respawn,movement}.rs
            game/combat/{handlers,apply}.rs
            game/commands/builtin/{summon,kill,damage,effect,spawnpoint,experience,attribute}.rs
plank-protocol packets/play/{living,combat,explosion,entity}.rs
plank-data  attributes.rs, entities.rs, effects.rs, physics.rs fields, generated tables
```

### Seam additions (D46)

`WorldContext` gains the entity store, the entity random, the id allocator handle and the
`AwardSink` (a no-op port called at vanilla's statistic and trigger sites with the id as a named
constant, so statistics later fill one adapter). `PlayerFacts` and the game-rule snapshot grow
(`entity_drops`, `mob_griefing`, `tnt_explodes`, the explosion drop-decay rules, the damage rules,
`natural_health_regeneration`, `keep_inventory`, `show_death_messages`, `immediate_respawn`,
`pvp`, `respawn_radius`, `max_entity_cramming`, `mob_drops`). `BlockBehaviour` gains
`entity_inside`, `step_on`, `fall_on`, `update_entity_movement_after_fall_on`,
`on_explosion_hit`, `drop_from_explosion`, `was_exploded` and the collision shape for an entity
context, with defaults, routed by the families to their modules; the reactor gains pressure
plates, tripwire, falling blocks, TNT, cake, respawn anchors and big dripleaf; `DEFERRED` keeps
only detector rails (vehicles) and M11's sculk blocks. `MemoryWorld::step(n)` runs the entity
phase and has a player helper (facts and a minimal living state), so every domain rule is tested
tick by tick in process. The application split its tracker into `game/tracking/` and gained the
phase skeleton, dispatch for `attack`, `interact`, `spectator_action`, `client_command` and the
release and stab player actions, and the new commands.

## Consequences

- One ordered store and index serve every entity kind, so M10b's projectiles and M11's mobs add
  kinds and ticks without new seams, and every order-sensitive rule sees Paper's order.
- Every entity rule runs on the same `BlockWorld` seam as the block rules and can be stepped in
  process with a seeded entity random; only the comparison with Paper changes mode.
- The living pipeline is domain code behind one port, so mobs reuse it unchanged; players' hurts
  from domain rules go through the outbox and keep vanilla's packet order.
- The attribute map and the enchantment evaluator replace the hard-coded attributes and the
  hand-written Unbreaking; tracking tests and earlier captures were re-baselined for the
  `update_attributes` packets held items and armor now cause.
- Hash orders Paper does not keep stable across starts (attributes, effects, enchantments) are
  replaced by registry or insertion order and compared as sets; the per-start difference is
  recorded, not chased.
- Frozen-step entity comparisons rely on NBT snapshots and saved state instead of movement
  packets, and living and combat comparisons run at real time with a one-tick window; both are
  slower than block suites, which is the accepted cost.
- Static entities are visible and preserved but inert until vehicles, frames and armor stands
  get their behaviour (M11 or later); the world keeps every stored entity exactly as before.
