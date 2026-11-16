# Third-party notices

## Ported code

Code ported from other open-source projects (see ADR 0006) is listed here with its origin,
license and copyright notice; each ported file keeps the notice in its header.

| Plank file | Origin | License | Copyright |
|---|---|---|---|
| `crates/plank-brigadier/src/**`, `crates/plank-brigadier/tests/upstream/**` | [Mojang Brigadier](https://github.com/Mojang/brigadier) 1.3.11 (library and its JUnit tests) | MIT | Copyright (c) Microsoft Corporation |

### Mojang Brigadier

`plank-brigadier` is a Rust port of Brigadier 1.3.11, Mojang's command parsing and dispatching
library, and of its test suite. Brigadier is distributed under the following license:

```text
MIT License

Copyright (c) Microsoft Corporation. All rights reserved.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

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
