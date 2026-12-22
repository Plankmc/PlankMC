# Mojang's creative content

Plank is published under GPLv3, but it does not redistribute Minecraft's creative content.
Two things the server needs are Mojang's:

- the English translations (`assets/minecraft/lang/en_us.json`), which render command
  feedback, errors and item names for the console and RCON;
- the structure templates (`data/minecraft/structure/**/*.nbt`), which structures and a few
  configured features place;
- the synchronized registry data (`data/minecraft/<registry>/**/*.json` for the registries
  vanilla synchronizes, plus the dimension types), which the server sends to clients that do
  not confirm the core data pack;
- the context number providers and enchantment providers
  (`data/minecraft/context_int_provider/**/*.json`,
  `data/minecraft/context_float_provider/**/*.json`,
  `data/minecraft/enchantment_provider/**/*.json`, plus the `data/minecraft/predicate/`
  entries the context providers name by id), which compute fuel times, compost chances and
  brewing fuel and enchant mob spawn equipment and raid weapons;
- the resolved tags (`data/minecraft/tags/**/*.json`), expanded and turned into the
  network ids the server sends in its Update Tags packet.

Everything else Plank reads from the game is a fact (block states, packets, loot tables,
recipes, world generation JSON) and stays committed under `data/<version>/`.

## Runtime

`plank-mojang` (adapter) reads both from the official server jar at runtime, the same
precedent as Paper:

1. At startup, before the world opens, `plank-server` calls `plank_mojang::Assets::ensure`
   for the targeted release (`plank_mojang::version::GAME_VERSIONS`, one entry per release,
   each with its pinned SHA-1).
2. The jar is cached next to the server as `cache/mojang_<version>.jar`. A cached jar whose
   SHA-1 matches is used **without any network access**, so an air-gapped host runs when the
   operator copies a verified jar there.
3. Otherwise the version manifest is read from Mojang's launcher metadata
   (`piston-meta.mojang.com`), the server download is resolved, and the jar is written to a
   temporary file, SHA-1 verified against both the manifest and the pinned checksum, and
   renamed into place. One log line names the URL and the destination.
4. If the jar is missing and cannot be downloaded, startup fails before the world opens with
   a message naming the expected SHA-1 and the path the jar belongs at.

The downloaded file is Mojang's bundler jar; the real server jar is nested at
`META-INF/versions/<version>/server-<version>.jar` and is extracted once to
`cache/mojang_<version>.server.jar`. Entries are read with a zip reader, no Java is needed.
Using the jar is subject to the [Minecraft EULA](https://www.minecraft.net/eula), and both
vanilla and Paper gate the start on it: they read `eula.txt` in the server directory (writing
it with `eula=false` when it is missing or unreadable) and stop with "You need to agree to the
EULA in order to run the server. Go to eula.txt for more info." until the file says
`eula=true`. Paper also accepts the `com.mojang.eula.agree` system property. Plank does the
same (the property is read from the environment), and its check runs **before** the download:
a start whose EULA is not accepted makes no network call and writes no jar.

`plank_data::lang::install`, `plank_data::worldgen::install_structure_templates`, the
registry installers and `plank_data::tags::install_tags` receive the data; all are idempotent. The dense template JSON is the same
format as before, so world generation behaviour is unchanged. A server running the older
release also reads the canonical release's jar at startup, because the engine runs on the
canonical tables while serving the older one.

## Derived files in the cache folder

Beside the jars, the cache folder holds what is derived from them, each written to a temporary
file and renamed into place. All of them can be deleted at any time; the next start makes them
again.

* `mojang_<version>-<sha1>.templates.json`: the converted structure templates.
* `ring_positions.bin`: the stronghold ring positions of the last world setups, so that a
  restart does not run the biome searches for them again (they cost a few seconds of processor
  time). A new world writes it when a chunk first needs the rings (a player joining, or
  pregeneration); one stopped before that searches once more at its next start. It is not
  Mojang content. It holds at most 8 entries (a few KiB), so worlds that share
  a cache folder share the file, the ninth setup dropping the oldest; of two servers writing at
  once one wins, and the other searches once more. An entry is found only under a key made of
  the seed, the biome source, the noise settings, the ring placement rules, the game and Plank
  versions, the file format and a fingerprint of the build's sources. A missing, damaged,
  foreign or unreadable file, or a folder that cannot be written, only means that the positions
  are searched, as without the file (at most one debug log line). The world folder is not
  involved. Flat worlds do not use it (their search costs nothing). The layout is described in
  `plank-worldgen`'s `structure::ring_cache`.

## Tests and tools

Tests and developer tools read the same cache through `plank_mojang::testing`
(`target/mojang-cache` at the workspace root, or `$PLANK_MOJANG_CACHE`), downloading once per
test host and verifying the SHA-1. Unit tests that only need a small template use a hand-written
fixture. `cargo xtask extract-lang` and `cargo xtask extract-templates` dump the content into
the ignored `target/xtask-cache/` for debugging.

## Paths to purge from git history before publishing

The lead runs `git filter-repo` at publish time. These paths held Mojang content in earlier
commits:

```text
data/26.3/lang_en_us.json
data/26.3/worldgen/structure_template/
data/26.4/lang_en_us.json
data/26.4/worldgen/structure_template/
crates/plank-data/src/generated/lang.rs
data/26.3/registry_data.json
data/26.3/dimension_types.json
data/26.3/dynamic_registries.json
data/26.4/registry_data.json
data/26.4/dimension_types.json
data/26.4/dynamic_registries.json
crates/plank-data/src/generated/registry_data_26_3.rs
crates/plank-data/src/generated/registry_data_26_4.rs
crates/plank-data/src/generated/dimension_types.rs
crates/plank-data/src/generated/synced.rs
crates/plank-data/src/generated/synced_26_3.rs
crates/plank-data/src/generated/synced_26_4.rs
data/26.3/context_providers.json
data/26.3/enchantment_providers.json
data/26.4/context_providers.json
data/26.4/enchantment_providers.json
crates/plank-data/src/generated/context_providers_26_3.rs
crates/plank-data/src/generated/context_providers_26_4.rs
crates/plank-data/src/generated/enchantment_providers_26_3.rs
crates/plank-data/src/generated/enchantment_providers_26_4.rs
data/26.3/tags.json
data/26.4/tags.json
crates/plank-data/src/generated/tags.rs
crates/plank-data/src/generated/tags_26_3.rs
crates/plank-data/src/generated/tags_26_4.rs
```

`crates/plank-data/src/generated/worldgen.rs` and its per-version successors
(`worldgen_26_3.rs`, `worldgen_26_4.rs`) also changed, but their old revisions only held
`include_str!` references to the template files above, never their content, so they do not need
to be purged (purging them would also remove the current world generation tables).
