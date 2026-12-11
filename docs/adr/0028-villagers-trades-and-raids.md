# ADR 0028: Villagers, trades and raids

- Status: Accepted (2026-12-11)
- Amends: [ADR 0010](0010-entities-and-poi.md) (authoritative POI records),
  [ADR 0022](0022-plugin-hooks-and-events.md) (village hooks) and
  [ADR 0023](0023-mobs-ai-and-pathfinding.md) (villager brains); follows ADR 0027.

## Context

Villages need durable claims as well as independent villagers: beds, workstations and bells
affect schedules, spawning and raids. Commerce has persistent offers and a live menu; a raid
outlives individual entities and must survive a restart. Keeping mutable references between
these systems would couple their lifetimes and make chunk unloading unsafe.

## Decision

### Villagers, brains and POIs

Each villager owns its data, inventory, gossip, offers and brain. Sensors populate memories;
adult and baby schedules select activities including work, rest, meeting and play, while
panic, hiding and raid activities react to threats. Stateful timed behaviors retain their
own `VillagerBehavior` state rather than sharing a single global scratch record. Job and home
acquisition, farming, breeding, social exchange and golem requests use the existing brain
and world interfaces.

The per-level POI index holds positions and tickets, not villager references. Loaded valid
sections retain their records and ticket counts; invalid sections are rebuilt from blocks,
retaining applicable claims. Block changes update the index, and records persist through the
storage port. This amends the invalidation-only rule in ADR 0010.

Gossip is stored by subject and type, decays and transfers, and contributes to trade prices.
Its saved list is compared as a set because Paper's identity-hash iteration order is not stable.

### Commerce and village life

Trade definitions and sets produce offers with costs, uses, demand, experience and discounts.
The merchant menu validates the customer and inputs, handles selection and transactions, and
returns remaining inputs on close. Villagers restock and advance; wandering traders have their
own saved spawner state, offers, goals and despawn timer. Village cats and zombie sieges have
their own spawning rules. A weakened zombie villager can be cured, transferring its villager
data, gossip and offers and applying the cure reputation.

### Raids and enchantment providers

Bad omen becomes raid omen in an eligible village and can start a live raid. The per-level
raid manager ticks waves and raider membership, updates a boss bar, and awards the hero effect
on victory. Raid data is saved as `raids.dat` per dimension, with root-file import for older
worlds. Bells, villager raid activities and raider goals participate in the chain.

Enchantment provider definitions are generated from the versioned data and consumed through
the provider module; support and remaining gaps are documented in
[known differences](../known-differences.md).

### Random streams and hooks

Entities share Paper's entity random, as ruled in ADR 0027. The level, brain gates, spawners,
raids and keyed trade sequences retain their own streams. A separate `jvm_shuffle_random`
stands in for the JVM shuffle stream; it must not consume the entity or level stream.
Child/entity oracle comparisons exclude entity-random fingerprints while retaining the
other compared fields. Village event hooks use the existing `GameHooks` interface rather
than a second event bus.

### Verification

Official-jar digests cover villager data and schedules, trades, POIs, gossip, breeding and cure,
spawners and raid transitions. They do not by themselves establish Paper hook parity or
end-to-end village outcomes. The differential suites and world-lab close are tracked in
[testing](../testing.md).

## Consequences

Villagers, merchants and raids now share durable world state without a shared mutable village
object graph. Random draw domains and POI ticket ownership are observable compatibility
boundaries. The remaining approximations, including raid ordering, map trades and gossip
serialization, are recorded in [known differences](../known-differences.md).

## Lessons

- A saved claim needs an owner and a release path across unload, interruption and conversion.
- Oracle captures must identify unstable order and random domains rather than hide them.
- A complete raid needs live application wiring and persistence as well as its state machine.
