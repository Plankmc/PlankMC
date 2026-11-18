# ADR 0006: Clean-room and reference policy

- Status: Accepted (2026-11-14)
- Amended by [ADR 0013](0013-data-probe.md) (2026-11-18): facts printed by Plank's own data
  probe run against the official jar count as data extraction.

## Context

Paper's server code is mostly Mojang's proprietary code plus patches. Translating it line by
line would make Plank a derivative work of proprietary code. Yet the reference is indispensable
for matching behaviour.

## Decision

- Decompiled vanilla source and the Paper repository live only in the git-ignored `reference/`
  directory, created by `cargo xtask decompile` and `cargo xtask paper-ref`.
- Contributors read them to understand behaviour and wire formats, then implement idiomatic
  Rust in their own words. Mojang jars and code are never committed.
- Open-source code (Mojang's MIT libraries such as Brigadier; GPL, LGPL or MIT code from Paper
  patches, Pumpkin or azalea) may be ported with attribution in the file header and in
  `THIRD_PARTY_NOTICES.md`.
- Data facts from the vanilla data generator are committed, as Pumpkin and PrismarineJS do.
- Behaviour is proven by differential tests against a real Paper server.

## Consequences

- Slower than transliteration, but legally sound, and it produces idiomatic Rust.
