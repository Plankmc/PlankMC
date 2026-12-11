# ADR 0027: Passive mobs, pets, mounts and vehicles

- Status: Accepted (2026-12-11)
- Amends: [ADR 0020](0020-entities-living-and-damage.md) (vehicles and passengers),
  [ADR 0022](0022-plugin-hooks-and-events.md) (interaction hooks),
  [ADR 0023](0023-mobs-ai-and-pathfinding.md) (species, goals and brains) and
  [ADR 0024](0024-natural-spawning-and-despawning.md) (generated creatures)

## Context

M11d brings passive animals, pets, mounts and vehicles into the live entity system.
They share breeding and ownership, but differ in their goals, inventories, movement and
persistence. Riding and leashes also connect independently saved entities and players. The
implementation must preserve random draw order without copying source code, and must not
lose a container's unrolled loot or a vehicle stack on save.

## Decision

### Randomness, goals and brains

Entities draw from the shared entity random `E`, following Paper's model, rather than
introducing a separate seeded generator for each animal. The breeding oracle uses separate
seeded parent and child streams: compare the offspring and other applicable fields, but do
not require its parent-random `R` line to match the shared-stream implementation. The
child's construction is not followed by a separate spawn finalization for breeding.

Each vanilla goal has one implementation, reused where species share it; mutable goal and
behavior state belongs to the instance, not a global singleton. Stateful brain behaviors use
their own state structs, in the same style as `VillagerBehavior`, when they need to retain
state across ticks. Brain shuffles use the world's separate shuffle random
(`WorldContext::shuffle_random`), the role called `jvm_shuffle_random` in the design, not
the entity or level stream.

Swimming uses smooth swimming movement control and the shared in-water vertical motion;
tadpoles use fish travel. Some trace rotations still differ by one unit in the last place;
these are recorded rather than concealed as exact traces.

### Species and interactions

Species records and their goals, brains and codecs cover horses, donkeys, mules, llamas,
camels, wolves, cats, ocelots, foxes, rabbits, turtles, frogs and tadpoles, axolotls, goats,
polar bears, bees, pandas, parrots, golems, sniffers, allays, happy ghasts, nautiluses,
dolphins and mooshrooms, including the undead mount variants. Shared tame state, ownership,
breeding, buckets and equipment avoid species-specific copies of common mechanics. Bee
occupants persist in hives; parrots can occupy player shoulders; egg and hatch paths create
their corresponding young. Village-dependent behavior remains with M11e.

### Vehicles, passengers and leashes

Boats and minecarts are live records with ticking, collision, damage and tracking, rather
than frozen saved entities. Boat water and land states and classic minecart rail movement
have separate physics; riding input, passenger placement, dismount and movement validation
use the shared mount system. Entity passengers save under `Passengers`, but players do not:
a riding player's `RootVehicle` stores the root entity and the UUID of the direct mount.
Logout archives the stack and join restores it, falling back to standing if attachment fails.

Leashes retain entity-UUID or fence-position holders, resolve holders after loading, send
link changes and apply distance and break rules; fence knots are live entities. Hooks for
leashing, unleashing, mounts and other interactions are catalogued in
[plugin hooks](../plugin-hooks.md).

### Containers and generated creatures

Chest boats and container minecarts share the entity-container path. A container with an
unrolled `LootTable` and seed keeps both until loot can actually be rolled: opening or
rewriting it must not silently replace the table with empty items. The broader limitation is
documented in [known differences](../known-differences.md).

Pregenerated creatures receive unique UUIDs within and across chunks; they must not reuse
the same generated identity when a world is opened by another server. The creature pass
and live entity loading preserve the existing chunk save contract.

### Verification

Official-jar fixtures include `mobdata_d`, `spawn_d`, `trace_d`, `breed`, `boat`,
`minecart`, `ride`, `leash`, `hive` and `rootvehicle`. The vehicle traces exercise physics
without claiming connected-client coverage. The breeding comparison follows the shared
random ruling above. [Testing](../testing.md) lists the available suites and the pending
milestone differential and world-lab additions.

## Consequences

- Animals, pets, mounts and vehicles participate in simulation, save/load and tracking
  instead of remaining opaque stored records.
- Dolphin treasure search still needs a structure locator; follow-ridden needs a player
  movement fact. Other open differences, including parked rotation traces, are listed in
  [known differences](../known-differences.md).
- Exact fixtures and statistical comparisons answer different questions: fixture matches
  do not by themselves establish Paper parity or connected-player behavior.

## Lessons

- Give each shared goal and container one owner before species work begins; duplicate
  implementations make integration and draw-order checks harder.
- Compare random streams according to their actual ownership, not merely equal seed labels.
- Test persistence at the boundary between players and entity stacks, as well as individual
  codecs; the same applies to generated creature UUIDs.
