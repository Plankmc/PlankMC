# Contributing to Plank

## Clean-room rules (read first)

Plank reimplements the *behaviour* of the vanilla and Paper servers. It must never contain
Mojang's code.

1. **Never commit Mojang code or binaries.** No decompiled source, no jars, no assets.
   `reference/` and `*.jar` are git-ignored for this reason.
2. **Read, then write in your own words.** You may read the decompiled vanilla source and the
   Paper repository in `reference/` to understand behaviour and wire formats. Then implement it
   idiomatically in Rust. Do not transliterate Java line by line.
3. **Open-source upstreams are different.** Mojang's MIT-licensed libraries (Brigadier,
   DataFixerUpper) and GPL/LGPL/MIT code from Paper patches, Pumpkin, azalea, etc. may be ported,
   keeping the original copyright notice and license in the file header and in
   `THIRD_PARTY_NOTICES.md`.
4. **Data is fine.** Facts extracted by the vanilla data generator (block states, registries,
   packet ids, tags) live in `data/<version>/` and drive code generation.
5. **Prove behaviour with tests.** Every ported behaviour should come with a unit test, a golden
   fixture captured from Paper, or a differential test. See [`docs/testing.md`](docs/testing.md).
6. **Record the mapping.** When you port a vanilla/Paper class, add a row to
   [`docs/porting-map.md`](docs/porting-map.md).

Short codes in comments, such as `M11a`, `R64` or "design D10", name milestones, rules and design
notes from before the source was published. Those notes are not in the repository.

## Architecture rules

The workspace follows a hexagonal layout. Dependency directions are enforced by
`cargo xtask check-arch`; see [`docs/architecture.md`](docs/architecture.md). In short:

- Foundation crates (`plank-types`, `plank-nbt`, `plank-data`) depend on nothing internal.
- Domain crates (`plank-world`, `plank-game`) are pure: no tokio, no filesystem, no network,
  no wall clock, no `unsafe`.
- `plank-app` holds the use cases and the tick loop. It is synchronous (no tokio).
- Adapters (`plank-net`, `plank-config`, `plank-worldgen`, ...) implement ports from
  `plank-ports`. They never depend on `plank-app` or on each other.
- `plank-server` is the only crate that wires everything together.

Significant decisions get an ADR in `docs/adr/`.

## Code style

- `cargo fmt` and `cargo clippy --workspace --all-targets -- -D warnings` must be clean.
- No `unwrap()`/`expect()` in non-test code unless an invariant makes failure impossible; then
  use `expect("reason the invariant holds")` with an `#[allow]` and a comment.
- Libraries return typed errors (`thiserror`); binaries and tooling may use `anyhow`.
- Public items have doc comments. Each crate's `lib.rs` documents its layer and responsibility.
- No global mutable state (the only exception is the session-lock registry, ADR 0009). Game logic touches world state only through the region context.

## Commits and pull requests

- [Conventional Commits](https://www.conventionalcommits.org/): `feat(net): ...`,
  `fix(protocol): ...`, `docs: ...`, `test(testkit): ...`, `chore: ...`.
- One logical change per commit. Generated code goes in the same commit as the generator change.
- A pull request must pass CI: format, clippy, tests, cargo-deny, architecture lint and the
  codegen drift check. Changes to the protocol, app or game crates also run the differential
  suite against Paper.
