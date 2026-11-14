# Testing: "it works like Paper"

| Level | What | Where | Command |
|---|---|---|---|
| Unit | Pure logic: palettes, bit storage, light, chunk tracking, NBT, identifiers | `#[cfg(test)]` in each crate | `cargo nextest run --workspace` |
| Property | Codec round-trips (VarInt, strings, NBT, positions), "never panics on garbage" | `proptest` in each crate | same |
| Oracle values | Values computed with real Java (offline UUIDs, `String.hashCode`) and vanilla data (state ids, registry order) | unit tests | same |
| End-to-end | A headless client joins an in-process Plank: status, login, configuration, play, chunks | `crates/plank-testkit/tests/plank_e2e.rs` | same |
| Differential | The same client script against **Paper 26.3 in Docker** and Plank; traces are normalised and compared | `crates/plank-testkit/tests/differential.rs` | `cargo nextest run -p plank-testkit --features docker` |
| Manual | The official 26.3 client joins `localhost:25565` | — | `cargo run --release -p plank-server` |
| Load / memory | N bots stay online; RSS and CPU recorded | `crates/plank-testkit/examples/bots.rs` | `cargo run --release -p plank-testkit --example bots -- 127.0.0.1:25565 5 60` |

## Differential tests

The Paper reference server is defined in `docker/paper/compose.yml` (itzg image, `TYPE=PAPER`,
`VERSION=26.3`, offline, superflat, fixed seed). `plank_testkit::harness::ensure_paper()` starts
or reuses it; Plank is started in-process with the same settings.

The test client decodes only what it must answer (keep-alives, teleports, chunk batches) and
records raw packet bodies, so Paper's bytes are captured independently of Plank's clientbound
codecs. Decoding Paper's bytes with Plank's decoders (and requiring every byte to be consumed)
therefore validates Plank's packet layouts against the reference implementation.

What is compared today:

| Check | Normalisation |
|---|---|
| Status JSON | `version.protocol`, `players.max`, MOTD text (`version.name` and online count differ by design) |
| Configuration sequence | Packet names in order |
| Registry data (32 registries) | Byte-identical entries and order; Paper-only `paper:*` entries are listed and excluded |
| Full registry data (client without known packs) | Same entries; Paper's NBT must be contained in Plank's (numbers by value, extra fields allowed) |
| Update Tags | Same tags with the same ids per registry (map order is hash order) |
| Play login | Max players, distances, dimension type and key, game mode, flat flag, sea level, hashed seed |
| Chunk (0, 0) | Heightmaps (order-insensitive), all 24 sections decoded value by value, light data byte-identical |

Paper throttles reconnections (4 s per IP, `bukkit.yml`), so the harness retries throttled
joins. The test client waits one tick before confirming the first teleport, as a real client
does: answering before the server's first tick trips vanilla's movement checks.

## Continuous integration

`.github/workflows/ci.yml`:

| Job | Runner | Steps |
|---|---|---|
| `check` | ubuntu, windows | fmt, clippy `-D warnings`, nextest, docs |
| `policy` | ubuntu | `cargo deny check`, `cargo xtask check-arch`, `cargo xtask codegen --check` |
| `differential` | ubuntu (Docker) | Paper reference container + differential suite |
