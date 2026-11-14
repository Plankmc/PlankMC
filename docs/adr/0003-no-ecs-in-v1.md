# ADR 0003: No ECS framework in v1

- Status: Accepted (2026-11-14)

## Context

Several Rust servers (Valence, FerrumC) build on `bevy_ecs`. Vanilla ticks each entity
completely before the next one, and many observable behaviours (collisions, item merging,
redstone) depend on that order. ECS schedulers run one system over all entities, then the next,
which reorders side effects. `bevy_ecs` also knows nothing about Folia-style regions, and its
API changes often.

## Decision

Use plain structs, enum dispatch for entity kinds, and id-addressed storage owned by the game
loop (per region later). Keep data layouts compact so that struct-of-arrays layouts can be
introduced where profiling justifies them.

## Consequences

- Ported behaviour stays close to the original control flow, which makes parity testing
  easier.
- Parallelism comes from regions (ADR 0004), not from system scheduling.
