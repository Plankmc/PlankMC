# ADR 0013: Data probe

- Status: Accepted (2026-11-18); extended 2026-11-20 for M9 (D33): per state the legacy
  `isSolid`, `isRedstoneConductor` (a level read sets the `dynamic` level bit),
  `isSignalSource` and `hasAnalogOutputSignal`; per block the `liquid` property; extended
  2026-11-21 for M9b (D36): per state the fire block's ignite and burn odds and `ignitedByLava`,
  per block the next weathering stage; a second probe program, `ClimateCases.java`, prints the
  climate vectors committed as `tests/fixtures/26.3/m9b/climate_cases.txt`, and the step copies
  the context number providers from the jar's data pack into `context_providers.json`;
  extended 2026-11-22 for M10 (D12, D44): per block the movement floats (friction, speed and
  jump factors, fall-distance reduction, bounce restitution) and the experience a broken block
  drops (a base plus `nextInt` draws, observed by breaking it on a minimal server level whose
  random answers its lowest, then its highest values), per state `isSuffocating`; new files
  `attributes.json`, `entity_types.json` (dimensions, tracking, flags, default attribute
  suppliers, Spigot's tracking class and Paper's activation type by entity class, player
  poses), `entity_data.json` (synched data layouts per entity class, read by reflection from
  the accessor fields, with their defaults), `mob_effects.json` and `potions.json`; the probe
  now first loads the data-driven registries from the jar's built-in data pack and binds the
  tags (`isSuffocating` reads a block tag; binding them changed no other block fact)
- Amends: [ADR 0006](0006-clean-room-policy.md)

## Context

M7 (block interaction, items) and M8 (light) need facts about every block, block state and item
that the vanilla data generator does not report: hardness, explosion resistance, the tool
requirement, the `replaceable` property, collision, outline, support and occlusion shapes,
face sturdiness, light emission and dampening, face occlusion shapes, fluids, sound types,
block entity types, the block of a block item, clone (pick block) items, crafting remainders
and more. In vanilla these are code (property lambdas, method overrides in a few hundred block
classes), not data. Writing them out by hand from the decompiled source would be slow,
error-prone and close to transliteration; shapes in particular are geometry and are better
read than retyped.

ADR 0006 allows committing data facts from the vanilla data generator. It says nothing about
facts obtained by other means.

## Decision

- Plank owns a small Java program, `xtask/probe/DataProbe.java`. `cargo xtask extract-data`
  runs it after the generator in an `eclipse-temurin:25-jdk` container against the cached
  official server jar (the inner jar and the bundler's libraries); `--probe-only` reruns just
  this step. The probe bootstraps the registries the way the generator does and prints JSON by
  calling the game's public methods on every block, block state and item, with an empty level
  at the origin. It is Plank's code: it calls the game, it does not contain or copy it.
- `xtask/src/probe.rs` verifies the output against the generator data already in
  `data/<version>/` (block and item order, state ranges, every referenced registry entry,
  occlusion and face occlusion shapes on the 1/16 grid, face shapes spanning their axis, clone
  items and remainders being plain single items) and writes four compact files:
  `block_physics.json`, `block_shapes.json`, `sound_types.json` and `item_blocks.json`. Any
  failed check fails the extraction.
- `cargo xtask codegen` turns them into static tables in `plank-data` (`physics`, `shapes`,
  `light`, `items`, `sound`), under the same rules as every other generated table (ADR 0005).
- States whose shapes depend on more than the state are flagged `dynamic` with a reason (random
  offset, a level read, the asking entity, vanilla's own dynamic-shape mark); the tables hold
  vanilla's answer for an empty level at the origin, without the random offset, and the
  behaviour that depends on the rest is ported by hand.
- **Amendment to ADR 0006**: running Plank's own probe against the official server jar to print
  facts is data extraction in the same sense as running the data generator. Its output may be
  committed under `data/<version>/` and in generated tables. The probe source is Plank's own
  and is committed; no Mojang code, jar or decompiled source is.

## Consequences

- Every block and item fact comes from the game itself and is regenerated per version with one
  command; drift is caught by `cargo xtask codegen --check` like any generated table.
- The extraction needs Docker and the cached jar, as before; normal builds still need neither.
- The probe can only see what public methods return for an empty level. Facts that depend on
  neighbours, block entities, entities or position are recorded as `dynamic` and remain hand
  work (scaffolding, powder snow, fluids' collision, shulker boxes, moving pistons, the random
  offset of plants).
- The 1/16 grid assumption holds for occlusion and face occlusion shapes (what light needs) but
  not for every collision or outline shape (chains, bamboo, lily pads, pressure plates, wall
  signs and banners, the lectern); those are kept as exact coordinates.
