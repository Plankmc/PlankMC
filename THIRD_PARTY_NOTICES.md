# Third-party notices

## Ported code

Code ported from other open-source projects (see ADR 0006) is listed here with its origin,
license and copyright notice; each ported file keeps the notice in its header.

| Plank file | Origin | License | Copyright |
|---|---|---|---|
| `crates/plank-brigadier/src/**`, `crates/plank-brigadier/tests/upstream/**` | [Mojang Brigadier](https://github.com/Mojang/brigadier) 1.3.11 (library and its JUnit tests) | MIT | Copyright (c) Microsoft Corporation |
| `crates/plank-world/src/light/*.rs` except `pending.rs` (engine; `storage.rs` nibble states) | Starlight, part of Moonrise by Spottedleaf, as shipped in Paper 26.3 (`paper-server/patches/features/0003-Moonrise-optimisation-patches.patch`) | GPL-3.0 | Copyright (c) Spottedleaf and the Paper contributors |

### Mojang Brigadier

`plank-brigadier` is a Rust port of Brigadier 1.3.11, Mojang's command parsing and dispatching
library, and of its test suite (`tests/upstream/`; the other tests are Plank's own). Brigadier
is distributed under the following license:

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

### Starlight (Moonrise)

Plank's light engine (`crates/plank-world/src/light/`) is a port of Starlight, the light
engine of Spottedleaf's Moonrise, as shipped in Paper 26.3 inside the patch
`0003-Moonrise-optimisation-patches.patch` (classes under
`ca.spottedleaf.moonrise.patches.starlight`). Paper is distributed under the GNU General Public
License version 3, and Spottedleaf is not among the authors who released their Paper
contributions under MIT, so the ported code is GPLv3, the same license as Plank. Each ported
file carries this header:

```text
Portions ported from Starlight, part of Moonrise by Spottedleaf, as shipped in Paper 26.3
(paper-server/patches/features/0003-Moonrise-optimisation-patches.patch).
Copyright (c) Spottedleaf and the Paper contributors.
Licensed under the GNU General Public License v3.0. See LICENSE and THIRD_PARTY_NOTICES.md.
```

The full text of the GNU General Public License version 3 is in [`LICENSE`](LICENSE).
`pending.rs` (Paper's order of pending block changes) and the engine tests under `tests/` are
Plank's own code.

## Data

`data/<version>/` contains facts (block states, registry entries, tags, packet ids, dimension
type parameters) produced by the data generator built into the Minecraft server. No Minecraft
code or assets are included.

Mojang's creative content is **not** redistributed: the English translations
(`assets/minecraft/lang/en_us.json`) and the structure templates (`data/minecraft/structure/`)
are read at runtime from the official Minecraft server jar, which the server downloads from
Mojang at first start (see the README's "First start"). The repository holds neither the jar nor
any content extracted from those two sources. Minecraft is a trademark of Mojang Studios /
Microsoft; Plank is not affiliated with them.

## Dependencies

Rust dependencies keep their own licenses. `cargo deny check licenses` verifies that all of
them are compatible with GPLv3 (see `deny.toml`). A release archive carries the licence texts
of the crates linked into its program in `THIRD_PARTY_LICENSES.txt`, and the copyright notices
of the Rust standard library in `RUST-LIBRARY-COPYRIGHT.html`. To list the crates of the
workspace:

```sh
cargo tree --workspace --edges normal --prefix none | sort -u
```
