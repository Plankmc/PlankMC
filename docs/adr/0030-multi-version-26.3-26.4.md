# ADR 0030: Multi-version in one build (26.3 and 26.4)

- Status: Accepted with amendment A1 (2026-12-13): v1.0 ships 26.3 and 26.4 in one build
- Research: [measured 26.3 -> 26.4 diff](../research/26.4-diff.md)

## Context

Plank v1.0 targets one Minecraft version (26.3, protocol 777, data version 5023) and its
tables are compiled in: `data/26.3/` is transformed by `cargo xtask codegen` into
`crates/*/src/generated/`, and `TARGET_VERSION` in `xtask/src/main.rs` selects it. Roadmap M15
asks for one build that can run more than one version, with the game version as a
configuration setting.

26.4 (protocol 778, data version 5136) is not a cosmetic update. The measured diff shows:
5148 static-registry id slots changed (blocks, items, sounds, entity types, components), the
block state space grew by 2117 states and 958 blocks changed their first state id, 142 play
packet ids shifted, the login flow was reworked (key/options packets replace hello/compression
negotiation), the commands packet moved to the configuration state, chunk storage gained a
generalized retrogen and an explicit noise-biome chunk, and 26.3 and 26.4 clients cannot join
each other's servers.

Two in-flight branches matter here: `feat/datapacks` is replacing the static tag lookup with
an owned runtime snapshot (`plank-datapack::Snapshot`, installed through
`plank_data::tags::install`), and `v1/datapack-guard` already has the world-copy guard with an
`Incompatibility::GameVersion` extension point.

## Decision

1. **The game version is a configuration setting.** `plank.toml` gains
   `[world] game-version` (default: the build's default, 26.3 for the v1.x line) and the
   server accepts `--game-version`. It is resolved before the world opens and is part of the
   running snapshot. A world whose stored `DataVersion` differs goes through the world-copy
   guard (see 6), never through a silent open. `server.properties` is not extended: it is
   vanilla's file.

2. **Per-version data is compiled in as separate tables, not as version-gated shared
   tables.** `data/<version>/` stays the committed fact set. `xtask` keeps a
   `SUPPORTED_VERSIONS` list; `extract-data` and `codegen` take one version (already
   parameterized) and codegen emits one module per version,
   `crates/plank-data/src/generated/v26_3/` and `v26_4/`, behind a `GameVersion` enum with
   accessors (`protocol()`, `data_version()`, `name()`, `tables()`). Rationale: almost every id
   in the diff moves, so a gate on each lookup would touch the whole hot path and every
   constant; separate tables keep the per-version fast path static and make the generated diff
   reviewable. Logic (behaviour, algorithms) is shared; only the data is duplicated. A build
   may feature-gate versions it does not ship to keep compile time and binary size down.

3. **Content that did not exist in a version is gated by the tables, not by scattered
   conditionals.** The version's registry tables simply lack the entries (`brittle_ice`,
   `frostbite`, `freezing`, `ice_caves`, ...). A small `Content` lookup maps a game-level kind
   to `Option<id>` for the few places that need "does this version have it" (block kind, item
   kind, entity kind, effect, biome). Any id that crosses a subsystem boundary is read from
   the snapshot; no constant id is shared across versions. Behaviour differences that are not
   content (ice formation rules, freezing damage, brittle ice cracking) read
   `GameVersion::at_least(V26_4)` at the call site, with a unit test per rule.

4. **One snapshot owns version, registries and tags.**
   `plank-datapack::Snapshot` gains the `GameVersion` and the per-version registry tables;
   `plank_data::tags`' installed snapshot becomes the built-in layer of that same snapshot
   (generation 0 = the configured version's built-in data) instead of a second global.
   `Resources::load(version, stack)` installs version, tags and registry view atomically, so a
   tick that took an `Arc<Snapshot>` sees one consistent world, and a `/reload` swaps all of
   it at once. This is the same ownership `feat/datapacks` introduces; the two branches must
   not grow parallel snapshots.

   Touch points:
   - `crates/plank-data/src/tags.rs`: the installed snapshot, `NETWORK_TAGS` as the built-in
     layer, `install`/`generation`.
   - `crates/plank-data/src/registry.rs` and `generated/registries.rs`: registry tables per
     version.
   - `crates/plank-data/src/lib.rs` and `generated/version.rs`: `GameVersion` and its
     accessors.
   - `crates/plank-datapack/src/snapshot.rs` and `tags.rs`: `Snapshot { version, stack, tags }`,
     `TagTable::load(version, stack)`.
   - `crates/plank-app/src/configuration.rs`: `build_plan` reads the snapshot's synchronized
     registries and tags instead of the static functions.
   - `crates/plank-app/src/game/datapacks.rs` and `crates/plank-app/src/lib.rs`: snapshot
     installation and the `WorldSetup` wiring.
   - `crates/plank-server/src/lib.rs`: resolve the configured version, run the world guard,
     load the snapshot before the world opens.
   - `crates/plank-ports/src/world_data.rs`: the level's data-pack selection and level save.
   - `crates/plank-anvil`: world inspection (`level.dat` `DataVersion`) and the copy.
   - `xtask/src/extract.rs`, `xtask/src/codegen.rs`, `xtask/src/main.rs`: the version list and
     per-version output paths.

5. **The protocol layer is per-version.** `plank-protocol` gets per-version packet id tables
   and per-version codecs for the packets whose payload changed. Unchanged packets keep one
   type; changed ones get a version-specific type or an enum tagged by version. The connection
   learns the version from the handshake, advertises the configured version in status, and
   disconnects a client of another version with the vanilla message (no ViaVersion in this
   ADR; the per-version adapter is its base). The login flow is the largest piece: 26.3's
   hello/compression exchange and 26.4's key/setup-compression/apply-options exchange are two
   implementations behind the same state machine. Packet ids are never assumed: encode and
   decode go through the version's table.

6. **World handling uses the existing copy guard plus a small adjacent-version upgrader.**
   - On open, `level.dat`'s `DataVersion` is compared with the configured version.
   - Equal: normal open.
   - Older (26.3 world on 26.4): `world_copy::inspect` returns
     `Incompatibility::GameVersion { stored, supported }` (the enum already exists in
     `v1/datapack-guard`). The operator answers Y/N (flag, `plank.toml` policy or console); on
     yes the world is copied to `world_vN`, the original is untouched, and the upgrader runs
     only on the copy: set `DataVersion`, fill missing registry entries from 26.4's built-ins,
     remap saved block/item/entity palettes by name and properties to the new ids (ids shifted,
     so raw ids must never be carried over), rewrite the chunk retrogen/biome fields, and drop
     or convert data components the new version no longer knows.
   - Newer (26.4 world on 26.3): refused by default with the same guard, or copy-with-removal:
     the console lists the blocks, items, entities, effects and biomes the target lacks, and
     only a confirmed copy is written. The original is never modified.
   - The upgrader is deliberately only for adjacent versions. A full DataFixerUpper port is a
     separate, larger effort (roadmap M15's low-confidence phase); worlds that skip versions
     are refused.

7. **Oracles.** Vanilla 26.4 is the primary oracle: worldlab already runs vanilla as a server
   (`--server vanilla`), so world-generation, world-open and protocol comparisons run against
   it on the remote VM. Paper 26.4 builds are experimental and used only where they work.
   26.3 golden worlds (saved by vanilla 26.3) test the upgrader: open the copy with the 26.4
   server and compare level/player data. Docker differentials stay on a cloud VM with Docker.

## Amendment A1 (2026-12-13): one canonical engine, 26.3 as a translated mode

Decision 2 (separate per-version tables read through the snapshot on every lookup) is replaced
for v1.0 by a cheaper and safer shape:

- **The engine runs on the newest tables (26.4) only.** Codegen emits the 26.4 tables as the
  canonical ids every crate already uses through constants; the hot path does not change.
- **26.3 is a mode, not a second engine.** Codegen also emits, from `data/26.3/`, translation
  tables keyed by name: for every synced registry (blocks and block states, items, entity types,
  sounds, particles, effects, data components, menus, ...) a canonical-id -> 26.3-id map
  (`None` when 26.3 lacks the entry), plus the 26.3 packet id tables, registry data, tags and
  the 26.3 commands tree. The protocol adapter translates at the boundary: packet ids, the
  fields that changed, and every id inside a packet (block states in chunks and updates,
  items in slots, entity types, sounds, particles, entity data).
- **Content gating keeps 26.3 worlds pure.** In 26.3 mode the content a 26.3 client cannot know
  never exists: worldgen uses the 26.3 worldgen data, the 26.4 blocks, items, mobs, effects,
  potions and recipes are absent from creative tabs, commands, loot and spawning
  (`GameVersion::has(...)` on the few entry points: registries, commands, loot, recipes,
  spawning, worldgen), so the translation's `None` case is an error path that is tested, not
  hit.
- **World files store names**, so ids never cross the disk; the DataVersion check and the
  `_vN` copy guard decide what opens (a 26.3 world in 26.4 mode is copied and upgraded; a 26.4
  world in 26.3 mode is refused).
- **Oracles**: in 26.3 mode the whole existing Paper 26.3 differential suite is the regression
  oracle (it must stay green); 26.4 mode is checked against vanilla 26.4 and Paper 26.4
  (experimental, pinned build).
- The `plank-datapack` snapshot (v1.1) stays independent of the version: it carries the
  version's built-in layer but does not own id translation.

## Amendment A2 (2026-12-23): 26.4.1 joins the 26.4 mode

26.4.1 (protocol 779, data version 5141, build time 2026-12-17) changed no data file and no
packet id; the changed classes are the version constants, the set game rule packet, the
heightmap handling of the chunk, one data fix and a few size limits (see
`docs/research/26.4-diff.md`). So it is not a third version:

- **One mode, two releases.** `GameVersion::V26_4` stays the only variant of the family. Its
  canonical release is 26.4.1: the facts, the `data/26.4/version.json`, the data version written
  to worlds (5141), the official server jar and the Paper reference are 26.4.1's. The
  configuration accepts both names (`26.4`, `26.4.1`) and selects the same mode.
- **Family key and release name are separate.** The family key (`GameVersion::family`, `26.4`)
  selects the tables and `data/26.4`; the release name (`release_name`, `26.4.1`) is what the
  status, messages, stored `Version.Name` and the jar pin use. No table was renamed.
- **Both protocols join.** The mode accepts protocols 778 and 779; every other protocol gets the
  same outdated client or server answer as before. The connection remembers the client's own
  protocol and uses it wherever the number enters a computation: the login key derivation, the
  known packs offer (each client is offered the core pack of its own release, so both skip the
  registry contents), the status answer (an accepted client gets its own number back, anyone
  else 779) and the decoding of the set game rule packet. That packet's 26.4.1 form (a registry
  id, a value of at most 64 characters, at most 256 entries) is translated to the internal
  identifier form at the session boundary.
- **Worlds.** The mode writes 5141 and reads 5141. A 26.3 world (5016 to 5023) or a 26.4 world
  (5136) is upgraded on a numbered copy as before, with the one new fix (5138: the stored
  `WORLD_SURFACE`, `OCEAN_FLOOR`, `MOTION_BLOCKING` and `MOTION_BLOCKING_NO_LEAVES` heightmaps
  of a chunk are dropped and recomputed on load). The pre-releases 5137 to 5140 are treated as
  26.4 data: the same one fix runs on the records older than 5138 and nothing else changes.
  Anything newer than 5141 is refused. The `level.dat` must say 5141 exactly (an older one
  takes the copy-and-upgrade path), but chunk, entity and player records are read from 5136 on:
  vanilla and Paper upgrade lazily, so a world they moved to 26.4.1 keeps 5136 records nobody
  touched. A chunk below 5138 is decoded with its four stored final heightmaps ignored, so they
  are primed again, and saving writes 5141. A 26.3 record in such a world stays refused. A world opened by the mode is in 26.4.1 format and
  cannot go back to a 26.4 server.
- **Not modelled.** The mod list payload and the client debug information limits do not apply:
  Plank decodes neither.

## Consequences

### Entries only 26.3 has

The translation tables record entries 26.4 dropped. In 26.3 mode the client must still receive
exactly what Paper 26.3 sends, so each one has an explicit decision (also in
`plank_data::translation::LEGACY`, covered by a test):

| registry | 26.3 entry | canonical 26.4 replacement | decision |
|---|---|---|---|
| command_argument_type | `brigadier:bool/float/double/integer/long` | `minecraft:bool/float/double/integer/long` | rename for 26.3 sessions |
| command_argument_type | `brigadier:string` | `minecraft:word`, `greedy_string`, `quoted_string` | all three merge to `brigadier:string` |
| command_argument_type | `minecraft:resource_key` | `minecraft:resource` | rename |
| command_argument_type | `minecraft:resource_or_tag_key` | `minecraft:resource_or_tag` | rename |
| context_key_set | `minecraft:command` | `minecraft:command_predicate`, `command_modifier` | both merge to `minecraft:command` |
| fluid | `minecraft:flowing_water` | `minecraft:water` | a water state with level > 0 is flowing |
| fluid | `minecraft:flowing_lava` | `minecraft:lava` | a lava state with level > 0 is flowing |
| particle_type | `minecraft:item_snowball` | `minecraft:item` | the item particle with a snowball stack |
| rule_test (10 entries) | `minecraft:all_of`, `always_true`, ... | registry moved to `rule_test_type` | 26.3 registry data is sent verbatim |
| sound_event | `minecraft:intentionally_empty` | none (empty optional) | silence sends this id to a 26.3 session |
| worldgen/density_function_type | `minecraft:interpolated` | `minecraft:upscale` | rename |
| worldgen/feature_type | `minecraft:large_dripstone` | none | content-gated: 26.3 mode uses 26.3 worldgen data |



- Two committed data trees and per-version generated modules: `cargo xtask codegen --check`
  covers each version, and compile time and binary size grow roughly with the number of
  versions (mitigated by feature-gating shipped versions).
- The id-shift problem is handled once, in the snapshot/codegen layer, instead of at every
  call site; but any remaining hard-coded id is a latent bug, so tests must build every
  version's tables.
- The protocol and login work is the largest risk: a 26.4 client must authenticate and play
  through a different exchange than 26.3.
- The world upgrader is a small, well-scoped subset of DataFixerUpper for adjacent versions;
  downgrades may lose content and must be explicit.
- v1.0 is unaffected: its default version stays 26.3 and its data and generated code are the
  26.3 module.

### Protocol adapter checklist (stage 3b)

`VersionAdapter` (`plank-protocol::version`) is the per-session boundary: `plank-net` gives
each connection one (from the configured `GameVersion`), translates every clientbound packet in
`Conn::send_raw`, the play writer and every serverbound packet before decoding, and an identity
adapter returns the packet untouched. Packet ids are always looked up by name in
`version_ids`; payload ids by name in `plank_data::translation`. Status per family:

| family | status | notes |
|---|---|---|
| packet ids, all states and directions | done | name-keyed both ways; the login flow is implemented separately per version (26.3 hello/compression, 26.4 key/options) |
| login and session crypto | done | 26.4 uses X25519/HKDF session keys, directional AES-128/CFB8, an HMAC-SHA256 key integrity value and the session-service digest; the 26.3 RSA/CFB8 exchange is unchanged |
| play login and respawn spawn info | done | 26.4 dropped the hashed seed and the debug flag from `CommonPlayerSpawnInfo`. The in-process form keeps both (the app fills them and a 26.3 session needs them on the wire); the codec writes what the target version has, and a same-version 26.4 session still runs these two packets through it |
| wrong-version clients | done | the handshake compares the client's protocol with the configured version and sends vanilla's `multiplayer.disconnect.incompatible` naming the server's version (only clients below protocol 754 are "outdated"); both directions tested end to end |
| block updates (`block_update`, `section_blocks_update`, `add_transient_block`) and `block_event` | done | unit-tested with the 26.3->26.4 state and block tables |
| entity types (`add_entity`) | done | |
| sounds (`sound`, `sound_entity`, `stop_sound`) | done | a `None` registry entry (silence) still needs its `LEGACY` decision |
| particles (`level_particles`, `explode`, entity data) | done | the option shape must survive the id change |
| effects (`update_mob_effect`, `remove_mob_effect`) | done | `mob_effect` ids are identical in both releases today |
| menus (`open_screen`) | done | |
| entity data values | done | block states, particles, villager type/profession and every registry-backed variant (the painting variant is a holder, id plus one) are translated; item stacks through the stack hook; and the per-entity slot index mapping (matched by field name, with the entity type tracked from `add_entity`/`remove_entities`) remaps or drops slots |
| chunk palettes | done | the section list is walked to its end (each container is self-describing, so the dimension's section count is not needed): single-value and indirect palettes are translated entry by entry, a direct palette by unpacking, translating and repacking every packed value; the packed words of an indirect palette and the light arrays are untouched |
| item stacks and their components | done | `EncodedStack`/`EncodedStackTemplate`/`EncodedItemCost` and the component patches are translated by `plank-items` through the protocol stack hook |
| recipe displays | done | `SlotDisplay` item stacks and items go through the same translation |
| command argument types | done | the parser is identified by name from the compiled-in registry (the hard-coded 26.3 `parser_id` is gone from decoding), its property layout is selected by name, and the adapter translates the id and re-encodes the properties; `brigadier:string`'s kind becomes `word`/`quoted_string`/`greedy_string` and back, and renamed or merged parsers resolve through the `LEGACY` decisions |
| registry data | done | each version sends its own synchronized list and entry data (26.4 adds `block_sound_set` and `dispense_behavior` after the registries 26.3 also has); entries cross the wire by name and the client assigns ids by index |

## Estimate, risks and order

Hand-written lines (code/tests), excluding generated tables (about 35k lines per extra
version, machine-written) and excluding a full DataFixerUpper port. Calibrated against
`plank-protocol` (17k lines), `plank-anvil` (25k), the world-copy guard (805 + 402 lines) and
`plank-data`'s generated tables (35k).

| phase | code | tests | basis |
|---|---|---|---|
| 1. `GameVersion`, config, snapshot ownership | 600-900 | 250-400 | guard + snapshot are ~1.2k lines today |
| 2. Multi-version extraction/codegen (incl. probe port) | 800-1200 | 300-500 | `xtask` 8.9k; data probe is the breakage |
| 3. Protocol tables, login flow, packet codecs | 2500-4500 | 1200-2500 | 25 changed protocol classes; login rewrite |
| 4. Content gating and behaviour | 1500-3000 | 800-1500 | grows with each gated mechanic |
| 5. World guard wiring + 26.3->26.4 upgrader | 1200-2500 | 700-1500 | anvil 25k; one version step |
| 6. Oracles, differentials, golden worlds | 300-600 | 800-1500 | worldlab + Paper harness exists |

Total for 26.3 <-> 26.4: roughly 7k-13k hand-written lines, plus the generated tables. A
full DataFixerUpper port would add 5k-15k or more and is out of scope here.

Main risks, highest first:

1. **Login/encryption rewrite** (26.4 key + options handshake) breaks authentication, proxies
   and the test client.
2. **Id shifts**: any constant block/item/entity/sound/component id, or saved palette carried
   across versions, silently corrupts worlds.
3. **Chunk format and retrogen**: the NBT keys are not yet measured; the upgrader needs a real
   world-open test.
4. **Overlap with `feat/datapacks` and `v1/datapack-guard`**: the version must join their
   snapshot and guard, not duplicate them.
5. **Incomplete 26.4 data** until `DataProbe.java` is ported.
6. **Weak Paper 26.4 oracle** (experimental): vanilla is the reference.
7. **Compile time/binary size** with every version's tables.

Suggested order (each step ends with its own tests and gate):

1. Land `feat/datapacks` and `v1/datapack-guard`; add `GameVersion` to their snapshot and the
   `DataVersion` check to the guard.
2. Port the data probe to 26.4, then make extraction/codegen loop over versions and commit
   both generated module sets.
3. Protocol version tables and the login-flow adapter; keep the 26.3 path passing.
4. Wire the version into the handshake, status and configuration plan.
5. Implement the 26.3 -> 26.4 upgrader behind the copy guard, then the explicit downgrade.
6. Gate the 26.4 content and behaviour, with a unit test per rule.
7. Run the vanilla 26.4 worldlab differential and the 26.3 golden-world upgrade test in a
   cloud sandbox; then re-measure against 26.4.1.
