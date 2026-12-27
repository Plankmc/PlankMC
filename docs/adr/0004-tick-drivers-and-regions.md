# ADR 0004: Tick drivers and the region-ready design

- Status: Accepted (2026-11-14)

## Context

Vanilla and Paper tick each world on one thread; Folia splits worlds into independent regions
ticked in parallel. Parity requires starting with single-threaded semantics, but multithreading
is the main long-term goal.

## Decision

- All mutable game state is owned by the game loop and never referenced by adapters. Adapters
  send messages (`Inbound`) and receive encoded packets through `ClientSink`.
- M2 implements the single-threaded driver: messages are handled between ticks in arrival
  order, at 20 TPS, with Paper's catch-up (at most five ticks owed, the rest dropped).
- Players and chunks are addressed by ids, never by shared references, so they can later be
  owned by regions.
- When entities and block updates arrive (M3–M4), game logic will receive a region context
  (chunks, entities, and a Folia-shaped task queue for cross-region work) instead of the whole
  server state. A `RegionizedDriver` (M13) then partitions worlds into regions ticked on a
  thread pool.

## Consequences

- Parity first, without blocking parallelism later.
- Cross-region mechanics (portals, ender pearls, raids) will need Folia-style rules.
