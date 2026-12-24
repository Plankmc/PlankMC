# ADR 0021: Projectiles and the player port

- Status: Accepted (2026-11-25)
- Amends: [ADR 0020](0020-entities-living-and-damage.md) (the entity kinds widen with projectiles
  and area effect clouds; the damage pipeline's shield step blocks; explosions gain damage
  settings, visuals and the trigger interaction) and
  [ADR 0017](0017-scheduled-ticks-and-tick-phases.md) (the entity phase takes a port to the
  players)

## Context

M10 simulated items, orbs, falling blocks and TNT, and let the entity phase hurt players only
through requests (`PlayerHurt`, `PlayerPush`, `PlayerIgnite`) that the application ran later, in
event order. A projectile cannot work that way: vanilla calls the victim's hurt inside the
projectile's own tick and reads the answer (an arrow bounces off a refused hurt, a piercing arrow
counts a hit, Loyalty reads dealt damage, a pearl teleports its owner). M10b (design B1 to B52)
adds the 13 projectile kinds and clouds, the items that throw and shoot them, dispensers,
shields, the mace, spears and elytra gliding on the same core. Paper 26.3 build 259 is the
oracle; spikes X1 and X2 settled its behaviour before the code.

## Decision

### Projectile kinds in the store (B2, B3)

`EntityKind::Projectile(Box<Projectile>)` holds the common projectile state (owner and the
left-owner latch, hit state, tick counters) and a `ProjectileKind` of 13 variants: arrow,
spectral arrow, trident, snowball, egg, ender pearl, experience bottle, splash potion, lingering
potion, small fireball, large fireball, wind charge and firework rocket. `EntityKind::
AreaEffectCloud` is separate. Movement is four families, each in vanilla's order: arrows move by
the old motion, then drag and gravity; throwables apply gravity and drag, then move; hurting
projectiles accelerate with inertia; fireworks follow their own rules. Float drags are widened to
double, which the trajectory fixtures replay exactly. Projectiles are never throttled by the
activation range. The saved form is a real NBT codec per kind in vanilla's key order (Paper's keys
kept). Flight, the collider clip (the world border included, fluids ignored), the single and
many entity hits, deflection and shooting live in `plank_game::entity::projectile`; block
reactions are `on_projectile_hit` by block class (targets, TNT, candles, chorus flowers, pots,
dripstone, bells, amethyst, big dripleaf), and buttons stay pressed while an arrow overlaps them.

### The player port and its ordering rule (B8, B9)

`PlayerPort` is the trait the entity phase calls instead of queueing requests: `living` (the
facts a hit reads about a player), `hurt` (the damage pipeline at once, answering a
`HurtOutcome`) and `apply` (a `PlayerChange`: teleport, effects, instant effects, extinguish,
impulse, motion). The domain tests use `MemoryPlayers`; a level without players uses `NoPlayers`.
`plank-app`'s `GamePlayers` implements it.

**Ordering rule: the implementation drains the entity outbox first.** Everything the entities
emitted so far goes to the clients before the hurt runs, so the packets interleave as Paper's
do (spike X1 S4: `damage_event`, the hurt sound, game event 6 to the owner, the hit sound, the
removal). Explosions, falling blocks and the other M10 users keep their deferred requests. A
death inside the port is a real outbox event (`EntityEvent::PlayerDied`) run by the drain at the
place of the hurt. A refused hurt zeroes nothing and the arrow's silent bounce follows the spike.
A hit with a source entity knocks back along the source; without one it pushes towards the
position or in a random direction and sends `hurt_animation`.

The app side also owns what is not a rule: the tracker rules per kind (arrows and tridents always
send position and rotation, hurting projectiles bundle motion with `projectile_power`, values
follow vanilla's dirty rules), owner ids in `add_entity` data, `sound_entity` fan-out and the
pearls of a player saved with its file and kept loaded by `ender_pearl` tickets.

### Server-side player motion

Knocked-back players travel on the server as vanilla's player tick does, and are put back where
the client left them. Motion from a packet or the last living tick goes out when the entity phase
starts; motion set in the entity phase goes out after the travel with the travel's result. A
push marks the pushed player as needing a sync (no motion of its own), and players push each
other after the travel.

### Item-use kinds (B32 to B36)

`interaction::item_use::UseKind` classifies a stack: consumable, bow, crossbow, trident, shield,
spear, spyglass and goat horn (the last two are recognised and not started), or none. Starting a
use sets the living flags and the use state; a release runs the shot: ammunition in vanilla's
order, power `(t^2 + 2t) / 3` with a refusal below 0.1, Multishot angles, Piercing, pickup rules,
crossbow charging and loading, the seven throwers, tridents with Riptide, and fireworks in the
air or on a block (`UseContext` carries the gliding flag). A release sends its projectile
at once through the drain. An item with a use cooldown and no use duration starts it after a
successful use.

### Explosion visuals and TRIGGER (B28, B29)

Explosions read their settings from an `ExplosionDamage` (the immune-block tag, a knockback
multiplier, no damage for wind, `spares_flying_players`) and report the players they hit. The
`explode` packet takes its particles, sound and block-particle list from `ExplosionVisuals`
chosen per source (TNT, the wind charge, the breeze's burst). `BlockInteraction::TriggerBlock`
makes the wind charge's explosion toggle wooden and copper doors, trapdoors and gates, press
buttons, pull levers, ring bells and put out candles; iron doors and copper bulbs never react
(`blocks::wind_trigger`). Projectiles and clouds are explosion victims, and fireballs and wind
charges are redirected to the causing entity.

### The impulse context (B29)

A player hit by a wind charge, or a mace attacker, gets vanilla's impulse context: the impact
position and a grace period of 40 ticks. While an impact is current the fall is capped at the
impact and the damage is ignored, and the larger grace wins when set again; the context resets
after the grace. Other explosions zero the grace. The flag is memory only (the player file does
not gain a key); a loaded context that restores an impact keeps the cap. A Wind Burst sets none,
because vanilla's explosion has no source entity.

### Shields, the mace, spears and elytra

The shield is a side-effect-free blocked-damage check (5-tick delay, bypass tag, piercing arrows,
the angle through the sine table) followed by the blocking effects inside the actual hurt:
durability, break events, the partial-block push, the axe's disable. A TNT explosion carries the
TNT's position so a shield facing it blocks. The mace's smash bonus, the 3.5-block area push and
Wind Burst, spear jabs (the ray, the kinetic charge, Lunge) and attack deflection of fireballs and
wind charges are in `plank_game::combat`. Elytra gliding follows Paper's player travel path, so
`fly_into_wall` is dealt to players (the design's first guess was wrong).

## Consequences

- Projectiles, shields, the mace, spears, elytra, dispensers shooting and the redstone parts
  (targets, buttons) match Paper in the frozen and real-time suites. Mobs, lightning and fishing
  remain for later milestones.
- Known gaps, listed in [known differences](../known-differences.md): Thorns and knockback
  resistance for projectile hits through the port, the simplified spin attack, the rocket boost
  on a glider's server motion, `FallFlying` not saved, spawn protection and the default game mode
  as parameters filled with defaults, small fireballs not redirectable (as vanilla), a Wind Burst
  firing at the attacker's next tick. (Note of 2026-12-23: the last one is closed; Wind Burst's
  explosion runs inside the attack.)
- The port makes the entity phase depend on the application for any rule that must answer
  immediately. New kinds that hurt players (mobs in M11) can use it, at the price of one drain per
  hit.
