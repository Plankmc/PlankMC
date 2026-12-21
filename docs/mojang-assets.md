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
  network ids the server sends in its Update Tags packet;
- the villager trades and trade sets (`data/minecraft/villager_trade/**/*.json`,
  `data/minecraft/trade_set/**/*.json`), whose pools draw from the resolved
  `minecraft:villager_trade` tags;
- the world generation registries (`data/minecraft/worldgen/**/*.json` for the thirteen
  registries the noise generation consumes), plus the biome generation settings derived
  from the biome files, which order each biome's carvers and placed features;
- the recipes (`data/minecraft/recipe/**/*.json`, subfolders such as `brewing/`
  included), whose registry order fixes the recipe indices, display ids and group
  numbers on the wire.

Everything else Plank reads from the game is a fact (block states, packets and loot
tables) and stays committed under `data/<version>/`.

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

`plank_data::lang::install`, `plank_data::worldgen::install_worldgen`,
`plank_data::worldgen::install_structure_templates`, the registry installers,
`plank_data::tags::install_tags`, `plank_data::trades::install_trades` and
`plank_data::recipes::install_recipes` receive the data; all are idempotent. The dense
template JSON is the same format as before, so world generation behaviour is unchanged.
A server running the older release also reads the canonical release's jar at startup,
because the engine runs on the canonical tables while serving the older one — with one
exception: only the running release's recipes are read there, and their text is handed
over to the recipe decode and freed by it, so no raw recipe text stays in memory.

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
crates/plank-game/src/village/trade_tables/vanilla_trades.json
data/26.3/worldgen/biome_generation_settings.json
data/26.3/worldgen/carver.json
data/26.3/worldgen/density_function.json
data/26.3/worldgen/feature.json
data/26.3/worldgen/material_condition.json
data/26.3/worldgen/material_rule.json
data/26.3/worldgen/multi_noise_biome_source_parameter_list.json
data/26.3/worldgen/noise.json
data/26.3/worldgen/noise_settings.json
data/26.3/worldgen/placed_feature.json
data/26.3/worldgen/processor_list.json
data/26.3/worldgen/structure.json
data/26.3/worldgen/structure_set.json
data/26.3/worldgen/template_pool.json
data/26.4/worldgen/biome_generation_settings.json
data/26.4/worldgen/carver.json
data/26.4/worldgen/density_function.json
data/26.4/worldgen/feature.json
data/26.4/worldgen/material_condition.json
data/26.4/worldgen/material_rule.json
data/26.4/worldgen/multi_noise_biome_source_parameter_list.json
data/26.4/worldgen/noise.json
data/26.4/worldgen/noise_settings.json
data/26.4/worldgen/placed_feature.json
data/26.4/worldgen/processor_list.json
data/26.4/worldgen/structure.json
data/26.4/worldgen/structure_set.json
data/26.4/worldgen/template_pool.json
crates/plank-data/src/generated/worldgen_26_3.rs
crates/plank-data/src/generated/worldgen_26_4.rs
data/26.3/recipes.json
data/26.4/recipes.json
crates/plank-game/src/generated/recipes_26_3.json
crates/plank-game/src/generated/recipes_26_4.json
```
