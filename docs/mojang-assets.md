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
  numbers on the wire;
- the advancements (`data/minecraft/advancement/**/*.json`, the hidden `recipes/` unlock
  tree included), whose plain identifier order (not the recipe order, which compares
  with the `.json` suffix) fixes the advancement indices the client and the save file
  see, and whose criteria keep their file order. The loader verifies every entry (a
  non-empty criteria object, requirement groups that are not empty, name known criteria
  and together every criterion, a parent that exists, a background on a root with a
  display) and gives the `recipes/` tree its exact shape: the empty root, and one
  rewarded recipe per entry that exists and is rewarded once, with one requirement
  group over every criterion, the `recipe_unlocked` criterion of that recipe and at
  least one criterion of the four kinds the unlock evaluator models, with exactly their
  conditions and known items, item tags and blocks. That the parents form no cycle is
  checked at server start over the ids alone;
- the loot tables (`data/minecraft/loot_table/`: the `blocks`, `entities`, `chests`,
  `barrels`, `dispensers`, `pots`, `archaeology`, `equipment`, `spawners`,
  `gameplay/fishing`, `gameplay/hero_of_the_village`, `carve`, `charged_creeper`,
  `harvest`, `shearing` and `till` folders, and the single tables
  `brush/armadillo` and the `gameplay` gifts and bartering) with the
  `data/minecraft/predicate/` files they name, and the trial spawner configs
  (`data/minecraft/trial_spawner/**/*.json`).
  The loader verifies every table (a known block or entity type, the table type of its
  folder, its random sequence where one is expected, known items and item tags, no air,
  predicates that resolve, no item modifier by id).

Everything else Plank reads from the game is a fact (block states and packets) and stays
committed under `data/<version>/`.

## Runtime

`plank-mojang` (adapter) reads both from the official server jar at runtime, the same
precedent as Paper:

1. At startup, before the world opens, `plank-server` calls `plank_mojang::Assets::ensure`
   for the targeted release (`plank_mojang::version::GAME_VERSIONS`, one entry per release,
   each with its pinned SHA-1).
2. The downloaded file is Mojang's bundler jar, cached next to the server as
   `cache/mojang_<version>.jar`. The real server jar is nested in it at
   `META-INF/versions/<version>/server-<version>.jar` and is extracted to
   `cache/mojang_<version>.server.jar`. That inner jar is the one the server reads, and each
   release pins its SHA-1 as well.
3. Every start checks the inner jar against its pin. When it matches, it is used **without
   any network access**, and the outer jar is neither hashed nor needed.
4. When the inner jar is missing or does not match, the outer jar is verified against its
   pin and the inner jar is extracted again: written to a temporary file, checked, and
   renamed over the old one. Replacing a wrong file logs one warning that names it. An
   air-gapped host therefore runs when the operator copies a verified bundler jar there.
5. If the outer jar is needed and is missing or wrong, the version manifest is read from
   Mojang's launcher metadata (`piston-meta.mojang.com`), the server download is resolved,
   and the jar is written to a temporary file, SHA-1 verified against both the manifest and
   the pinned checksum, and renamed into place. One log line names the URL and the
   destination. The jar download has no limit on its length: only connecting and the wait
   for the response header (30 s each) and a connection that moves no data for 30 s are
   limited; the two JSON requests take 30 s at most each. A download that takes more than
   5 s logs how far it is every 5 s. A stop (Ctrl+C, SIGTERM, `stop` on the console) ends
   the download at the next read or request, keeps no file and ends the start normally.
6. If the inner jar cannot be made right (no verified outer jar and no download, or the file
   cannot be replaced), startup fails before the world opens with a message naming the file,
   the expected SHA-1, what was found and the cause. When the cause is the outer jar, it
   also says where that one belongs.

Entries are read with a zip reader, no Java is needed.

The structure templates are converted once and cached as
`cache/mojang_<version>-<inner pin>-f<format>.templates.json`, with a checksum of the content.
A damaged file is converted again from the inner jar. Older builds wrote
`cache/mojang_<version>-<outer pin>.templates.json`; those files are not read any more and may
be deleted.

Using the jar is subject to the [Minecraft EULA](https://www.minecraft.net/eula), and both
vanilla and Paper gate the start on it: they read `eula.txt` in the server directory (writing
it with `eula=false` when it is missing or unreadable) and stop with "You need to agree to the
EULA in order to run the server. Go to eula.txt for more info." until the file says
`eula=true`. Paper also accepts the `com.mojang.eula.agree` system property. Plank does the
same (the property is read from the environment), and its check runs **before** the download:
a start whose EULA is not accepted makes no network call and writes no jar. Plank also asks at
an interactive console and takes `--eula true` or the environment variable `EULA=true`; each of
these writes `eula=true` to the file.

`plank_data::lang::install`, `plank_data::worldgen::install_worldgen`,
`plank_data::worldgen::install_structure_templates`, the registry installers,
`plank_data::tags::install_tags`, `plank_data::trades::install_trades` and
`plank_data::recipes::install_recipes`, `plank_data::advancements::install_advancements` and
the slots of `plank_data::loot` receive the data; all are idempotent. The dense
template JSON is the same format as before, so world generation behaviour is unchanged.
A server running the older release also reads the canonical release's jar at startup,
because the engine runs on the canonical tables while serving the older one — with one
exception: only the running release's recipes, advancements, loot tables and trial spawner
configs are read there, and their text is handed over in the compact form `plank_data::packed` writes, so no raw text stays
in memory: an idle server holds one compressed block per table, validates the entries at
start one at a time (each decoded and dropped, keeping no manager), and builds the
decoded manager at the first use, after which the block is freed. The recipe unlock table
(only tests ask for it) is derived on demand from the advancement manager and the recipe
manager. The loot works the same way, with one block for the block tables, one for every
other table (each with the predicates its tables name) and one for the trial spawner
configs; each table is packed as soon as it is read.

## Derived files in the cache folder

Beside the jars, the cache folder holds what is derived from them, each written to a temporary
file and renamed into place. All of them can be deleted at any time; the next start makes them
again.

* `mojang_<version>-<inner pin>-f<format>.templates.json`: the converted structure templates
  (above).
* `ring_positions.bin`: the stronghold ring positions of the last world setups, so that a
  restart does not run the biome searches for them again (they cost a few seconds of processor
  time). A new world writes it during its setup, before `Done`: the spawn search generates
  chunks, which need the rings. It is not Mojang content. It holds at most 8 entries (a few
  KiB), so worlds that share a cache folder share the file, the ninth setup dropping the
  oldest; of two servers writing at once one wins, and the other searches once more. An entry
  is found only under a key made of the seed, the biome source, the noise settings, density
  functions and noises as read from the jar, the ring placement rules, the game and Plank
  versions, the file format and a fingerprint of the build's sources. A missing, damaged,
  foreign or unreadable file, or a folder that cannot be written, only means that the positions
  are searched, as without the file (at most one debug log line). The world folder is not
  involved. Flat worlds do not use it (their search costs nothing). The layout is described in
  `plank-worldgen`'s `structure::ring_cache`.

## Tests and tools

Tests and developer tools read the same cache through `plank_mojang::testing`
(`target/mojang-cache` at the workspace root, or `$PLANK_MOJANG_CACHE`), downloading once per
test host and verifying the SHA-1; a test process checks each release's jar once. Unit tests that only need a small template use a hand-written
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
data/26.3/advancements.json
data/26.4/advancements.json
data/26.3/recipe_unlocks.json
data/26.4/recipe_unlocks.json
crates/plank-game/src/generated/advancements_26_3.json
crates/plank-game/src/generated/advancements_26_4.json
crates/plank-game/src/generated/recipe_unlocks_26_3.json
crates/plank-game/src/generated/recipe_unlocks_26_4.json
data/26.3/loot_blocks.json
data/26.3/loot_entities.json
data/26.3/loot_chests.json
data/26.4/loot_blocks.json
data/26.4/loot_entities.json
data/26.4/loot_chests.json
crates/plank-game/src/generated/loot_blocks_26_3.json
crates/plank-game/src/generated/loot_blocks_26_4.json
crates/plank-game/src/generated/loot_entities_26_3.json
crates/plank-game/src/generated/loot_entities_26_4.json
crates/plank-game/src/generated/loot_chests_26_3.json
crates/plank-game/src/generated/loot_chests_26_4.json
crates/plank-game/src/loot/trial_chamber.json
crates/plank-game/src/generated/advancements.json
crates/plank-game/src/generated/loot_blocks.json
crates/plank-game/src/generated/loot_chests.json
crates/plank-game/src/generated/loot_entities.json
crates/plank-game/src/generated/recipe_unlocks.json
crates/plank-game/src/generated/recipes.json
data/26.3/worldgen/structure_template.json
crates/plank-data/src/generated/context_providers.rs
crates/plank-data/src/generated/enchantment_providers.rs
crates/plank-data/src/generated/registry_data.rs
crates/plank-data/src/generated/worldgen.rs
```

Some loot tables and the trial spawner configs were also written by hand as text inside
`crates/plank-game/src/loot/entity.rs`, `loot/fishing.rs` and
`block_entity/trial_spawner.rs`; earlier revisions of those files held them, which a path
purge does not remove.
