# Third-party notices

## Ported code

Plank currently contains **no code ported from other projects**. When code from an
open-source project is ported (see ADR 0006), list it here with its origin, license and
copyright notice, and keep the notice in the file header.

| Plank file | Origin | License | Copyright |
|---|---|---|---|
| — | — | — | — |

## Data

`data/<version>/` contains facts (block states, registry entries, tags, packet ids, dimension
type parameters) produced by the data generator built into the Minecraft server. No Minecraft
code or assets are included. Minecraft is a trademark of Mojang Studios / Microsoft; Plank is
not affiliated with them.

## Dependencies

Rust dependencies keep their own licenses. `cargo deny check licenses` verifies that all of
them are compatible with GPLv3 (see `deny.toml`). To list them:

```sh
cargo tree --workspace --edges normal --prefix none | sort -u
```
