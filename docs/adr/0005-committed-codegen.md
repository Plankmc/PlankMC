# ADR 0005: Generated code is committed

- Status: Accepted (2026-11-14)

## Context

Block states, registries, tags and packet ids come from the vanilla data generator, which needs
Java 25 and Mojang's server jar. Generating at build time (`build.rs`) would make every build
depend on Java, Docker and network access, slow builds down, and hide changes from review.

## Decision

- `cargo xtask extract-data` runs the generator in Docker and writes compact, verified JSON to
  `data/<version>/` (committed; facts only, no Mojang code).
- `cargo xtask codegen` writes table-driven Rust (static arrays indexed by id, not giant enums)
  to `crates/*/src/generated/` (committed, marked `@generated`, skipped by rustfmt).
- CI runs `cargo xtask codegen --check` and fails on drift.

## Consequences

- Normal builds need neither Java nor network access; version bumps are reviewable diffs.
- Generated files can go stale, which the CI check catches.
