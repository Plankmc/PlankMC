# Packet oracle: the Docker-suite tap runs

Step 2 of the oracle coverage work: every module of the Docker profile's `plank-testkit`
binary was run with the packet tap on (`--features docker,packet-tap`), and the recorded
frames were decoded by the vanilla 26.3 codecs (`cargo xtask packet-oracle --reencode`).
Each group ran in its own 6-vCPU cloud sandbox with the Docker profile of
`.config/nextest.toml`; the tap directory is the default `target/packet-tap`.

The groups split the 44 modules of the Docker profile by module name:

| group | module regex |
|---|---|
| g0 | `differential`, `differential_interop`, `differential_maps`, `differential_raids`, `differential_sleep`, `differential_statics`, `differential_weather`, `paper_smoke` |
| g1 | `carryover_e2e`, `differential_animals`, `differential_block_entities`, `differential_blocks`, `differential_bosses`, `differential_combat` |
| g2 | `differential_commands`, `differential_dimensions`, `differential_entities`, `differential_fire` |
| g3 | `differential_fluids`, `differential_growth`, `differential_hostiles`, `differential_inventory`, `differential_living` |
| g4 | `differential_mobs`, `differential_mounts`, `differential_multiplayer`, `differential_online`, `differential_pets`, `differential_projectiles`, `differential_proxy` |
| g5 | `differential_rails`, `differential_recipes`, `differential_redstone`, `differential_save`, `differential_sculk`, `differential_signed_chat`, `differential_spawning`, `differential_swim` |
| g6 | `differential_ticks`, `differential_trades`, `differential_vehicles`, `differential_villages`, `differential_workstations`, `differential_worlds` |

## Results

| group | ids recorded | decode errors | trailing bytes | re-encode warnings |
|---|---|---|---|---|
| g0 | 56 | 0 | 0 | 5 ids |
| g1 | 85 | 0 | 0 | 9 ids |
| g2 | 87 | 0 | 0 | 9 ids |
| g3 | 79 | 0 | 0 | 9 ids |
| g4 | 75 | 0 | 0 | 8 ids |
| g5 | 74 | 0 | 0 | 5 ids |
| g6 | 65 | 0 | 0 | 7 ids |

Every recorded frame decoded: no group had a decode error or leftover bytes. The union of the
groups is 115 clientbound ids, and it adds no id to the committed coverage table (127 ids with
the generated corpus), so the never-list stays at the 44 ids without a send path
([packet-oracle-never.md](packet-oracle-never.md)).

The re-encode warnings are the known non-canonical fields, not bugs: component and registry
map ordering in `system_chat`, `update_tags`, `update_recipes`, `update_advancements` and
`disguised_chat`; section and palette ordering in `level_chunk_with_light`; equipment slot
ordering in `set_equipment`, `container_set_slot`, `set_player_inventory`; NBT map ordering in
`block_entity_data`; the component ordering of `login` and `custom_query`; and
`player_combat_kill`'s message component. The full per-id table of each group is in the
oracle report the command prints.

## World lab runs

The world lab binary (`plank-worldlab`, built with `plank-net/packet-tap`) ran three short
scenarios in one sandbox and the oracle decoded their frames too:

| run | command | result |
|---|---|---|
| entities | `entities --scenario scenarios/entities/drop.txt --seconds 20` | ran, frames recorded |
| mobs | `mobs --scenario scenarios/mobs/pasture.txt --runs 1 --seconds 20` | DIFFERENT (one run only: the distribution checks need more runs; `hens_c.mean_displacement` and two heat maps) |
| chunk generation | `run --type flat --radius 2` | disk EQUAL and net EQUAL, 25 chunks |

The combined tap has 52 clientbound ids and the oracle reported 0 decode errors (9 re-encode
warnings). None of the ids is new for the coverage table. The full mobs and spawning scenarios
are statistical and are meant for the sharded world lab (`shard.sh`), not one sandbox.

## Empty block-entity update tag

How a `level_chunk_with_light` block entity with no update tag is encoded: the bare `TAG_End`
byte (`Nbt(None)`, `00`) or an empty compound (network form `0A 00`). All three checks agree on
`00`:

- **26.3 jar codec.** `javap` shows `ClientboundLevelChunkPacketData$BlockEntityInfo` stores
  its tag as `java.util.Optional<CompoundTag>`. Its `STREAM_CODEC` uses
  `ByteBufCodecs.OPTIONAL_COMPOUND_TAG` (not the non-null `TRUSTED_COMPOUND_TAG` used by
  `ClientboundBlockEntityDataPacket`), and its factory maps an empty update tag from the block
  entity to `Optional.empty()`. On the wire the absent optional is the single `00` byte; the
  codec also accepts an empty compound as the present-empty optional (`0A 00`).
- **Oracle.** Frames from `encode_chunk` for a chunk (10, 10) with a chest at local (15, -64, 0)
  were decoded with `cargo xtask packet-oracle --reencode`. The `TAG_End` frame
  (`block_entities = 01 f0 ff c0 01 00`) decoded with 0 errors, 0 trailing bytes and 0 re-encode
  warnings; the empty-compound frame (`01 f0 ff c0 01 0a 00`) also decoded with 0 errors and 0
  warnings. Both decoded chunks re-encode byte-identically to their originals. The earlier
  oracle rejection in `c6ef605a` was the `block_entity_data` packet: its non-null compound codec
  rejects `00` with `Expected non-null compound tag`, while `0A 00` decodes cleanly.
- **Paper 26.3-259 bytes.** A throwaway Paper capture (chunk (0, 0) after `setblock 3 -60 3
  minecraft:chest` and `setblock 5 -60 3 minecraft:furnace`) sends the block-entity list
  `02 33 ff c4 01 00 53 ff c4 00 00`. The chest entry is `33 ff c4 01 00` (packed xz `0x33`,
  y `-60`, type `1`, tag `00`) and the furnace entry is `53 ff c4 00 00` (packed xz `0x53`,
  y `-60`, type `0`, tag `00`). The committed Paper fixture
  `tests/fixtures/26.3/block_entities/probe_be.update_tags.json` shows the same `00` for its
  chest and decorated-pot entries.

Decision: chunk block entities without an update tag carry the single `TAG_End` byte `00`
(26bfa9fd); `block_entity_data` packets keep a compound (`0A 00` when empty). The corpus covers
both chunk forms (all types with `TAG_End`, one entry with an empty compound, one with
content), and `block_entity_data` only with compounds.

## Docker test failures in these runs

The oracle still ran over the frames of every group (the wrapper kept going after a failing
suite), but several differential suites failed in the sandbox; their counts differ between
runs of the same group, so they look flaky in this 6-vCPU environment. Whether the tap build
contributes was not investigated. They are not oracle decode failures:

- g0: none.
- g1: `carryover_e2e::carryover_exact`, `differential_blocks::blocks_differential`,
  `differential_combat::{combat_ghast_return, combat_hits, combat_mace, combat_rules, combat_shields}`.
- g2: `differential_commands::commands_differential`,
  `differential_dimensions::{execute_in_and_cross_level_tp, level_types_differential}`,
  `differential_entities::{entities_contact, entities_tnt}`, `differential_fire::fire_exact`.
- g3: `differential_growth::growth_statistics`, `differential_inventory::inventory_differential`,
  `differential_living::{effects_and_totems, death_and_respawn, food_and_eating}`.
- g4: `differential_online::{online_login_matches_paper, prevent_proxy_connections_sends_the_ip}`,
  `differential_projectiles::projectiles_dispensers`.
- g5: `differential_save::vanilla_layout_import_opens_in_paper`,
  `differential_signed_chat::signed_chat_matches_paper`.
- g6: `differential_vehicles::cart_loop`, `differential_worlds::terrain_world_parity`.
