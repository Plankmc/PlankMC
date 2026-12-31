# Building and developing Plank

See also [CONTRIBUTING.md](../CONTRIBUTING.md) for the clean-room rules and the commit conventions,
and [testing.md](testing.md) for the test suites.

## Building

Requirements:

- Rust, the version pinned in `rust-toolchain.toml` (rustup installs it on first use).
- A C compiler (`gcc` or `clang`) on Linux; the MSVC toolchain and the Visual Studio Build
  Tools on Windows.
- Docker only for the developer tooling that runs Java and for the tests against Paper, not to build or
  run the server: Docker Engine on Linux
  (add your user to the `docker` group), Docker Desktop with the WSL2 backend on Windows.
- [`cargo-nextest`](https://nexte.st) 0.9.115 or newer to run the tests.

These two commands are the same in a Linux shell and in PowerShell:

```sh
cargo build --release
cargo run --release -p plank-server
```

## Releasing

`cargo xtask dist` builds `plank` for the system it runs on (Linux or Windows) and writes the
release archive and `SHA256SUMS.txt` into `target/dist`. The archive holds the program, the
licences and a first-start `README.txt` (from `packaging/`). The command fails when the program
names a directory of the build machine or a linked crate has no licence text.
`cargo xtask dist-check <archive>` unpacks the archive and starts the program in it (it accepts
the Minecraft EULA for that unpacked folder). A tag `v<version>` that matches `Cargo.toml` makes
`.github/workflows/release.yml` build both archives and a draft release.

For a faster Linux program, `cargo xtask pgo-train` makes a training profile and
`cargo xtask dist --pgo-profile <file>` builds with it. It is off unless asked for; see
[release builds with a training profile](release-pgo.md).

The release checklist, with the decoding of recorded frames by the real client's codecs, is in
[docs/testing.md](testing.md#release-checklist).

## Repository layout

| Path | Contents |
|---|---|
| `crates/` | The Cargo workspace members (see [`docs/architecture.md`](architecture.md)) |
| `xtask/` | Developer automation: data extraction (the vanilla data generator and Plank's data probe), code generation, reference setup, architecture lint |
| `data/<version>/` | Data extracted from the vanilla server's built-in data generator |
| `docker/paper/` | The Paper reference server used by differential tests |
| `tests/fixtures/` | Golden packet captures and world fixtures recorded from Paper |
| `docs/` | Architecture, ADRs, roadmap, testing strategy, porting guide |
| `reference/` | *Git-ignored.* Local Paper clone and decompiled vanilla source, for reading only |

## Development

```sh
cargo fmt --all                                   # format
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run --workspace                     # unit, property and golden tests
cargo xtask check-arch                            # enforce the hexagonal dependency rules
cargo xtask codegen --check                       # generated code is up to date
cargo deny check                                  # licenses and advisories
```

The differential suites compare Plank with Paper servers in Docker
([`docs/testing.md`](testing.md)):

```sh
docker compose -f docker/paper/compose.yml up -d --wait
cargo nextest run --workspace --features plank-testkit/docker --profile docker --run-ignored all
```

Developer tooling (`extract-data` and `decompile` run Java in Docker):

```sh
cargo xtask extract-data      # run the vanilla data generator and the data probe, refresh data/<version>/
cargo xtask codegen           # regenerate Rust tables from data/<version>/
cargo xtask paper-ref         # clone Paper into reference/paper (read-only reference)
cargo xtask decompile         # decompile the vanilla server into reference/vanilla-src
```

See [`CONTRIBUTING.md`](../CONTRIBUTING.md) for the clean-room rules and the commit conventions.
