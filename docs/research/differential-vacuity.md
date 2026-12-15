# Differential vacuity audit (v1.0 test soundness)

Scope: every differential test function added or changed between `5f88a89a` and `f648a5b3`
in `crates/plank-testkit/tests/`. A differential passes vacuously when the feature never ran
and both traces are equally empty (or are reduced to the same trivial content by a filter or
mask). Each test below was read for what it compares and how its lines are filtered.

The rule applied: the comparison itself is never loosened. Where the compared lines alone
could not prove that the event happened, an explicit assertion was added to the script, which
runs on Paper and on Plank separately (`Lab::require_lines` for trace lines, `data get` for
saved entity data, `anyhow::ensure!` for saved block state and brain memories).

Verdicts: **was fine** (the existing rows already fail when the event is missing),
**fixed** (an explicit per-server assertion was added), **excluded** (owned by the trial
spawner/omen worker on `feat/v1-gaps-m3`).

| File | Test | What proves it is non-vacuous | Verdict |
| --- | --- | --- | --- |
| differential_animals | `hatching` | new: steps until a `turtle` `add_entity`, `ensure!` within 100 ticks | fixed |
| differential_animals | `hive` | new: `require_lines` a `block_update` after the shears and after the bottle | fixed |
| differential_animals | `golem_build` | new: `require_lines` the iron, snow and copper golem spawns. Finding: the pumpkins were placed with `/setblock`, which never checks the golem pattern, so all three golems were never built; they are now placed by the player. Paper's iron-golem `update_advancements` stays masked (Plank has no advancements, X2 S15) | fixed |
| differential_animals | `snow_trail` | new: `ensure!` a `snow` `block_update`. Open finding: the row was `snow appeared false` on both servers; with `mob_griefing` on (the obvious gate) the golem still left no snow in 1000 ticks, so the assertion fails on Paper and Plank and the cause is not yet found | still vacuous (open) |
| differential_block_entities | `block_entities_vault` | existing pin requires `block.vault.close_shutter` on both sides | was fine |
| differential_block_entities | `block_entities_trial_spawner_omen` (new) | new: `ensure!` the saved spawner state is `ominous=true`. Finding: the lab's `spawn_mobs false` (and a peaceful level) stopped the spawner from ever detecting the player, so the omen never converted on either server; the setup now sets survival, `spawn_mobs true` and normal difficulty. The 25 per-tick rows were folded into one record (the 20-tick detection phase follows each server's game time) and absolute times are masked | fixed |
| differential_block_entities | `block_entities_ominous_vault` (new) | existing pin requires the ejected item row on both sides | was fine |
| differential_blocks | `blocks_script` | new: `wait_ack` waits for the `block_changed_ack` of each place/use before the record ends (a loaded server could otherwise record the action empty) | fixed |
| differential_bosses | `creaking_heart` | new: `require_lines` the `creaking` spawn and its `remove` after the heart is broken | fixed |
| differential_combat | `ghast_return` | new: `require_lines` the fireball hit; the 50-tick wait is ticks, not wall time | fixed |
| differential_combat | `mace` | new: `require_lines` every smash; heals and setup waits are tick counts | fixed |
| differential_commands | `load_and_login` | existing file-content comparisons; the fixed sleep is now a poll until the undo is on disk | was fine |
| differential_dimensions | `saved_nether_and_end_players_join` | new: asserts the respawn arrived and the whole view is in the client's hands (`wait_join_view`) | fixed |
| differential_fluids | `buckets` (`use_bucket`) | new: waits for the `block_changed_ack` before the record ends; saved item rows follow the key uses | fixed |
| differential_hostiles | `conversions` | new: steps until the expected mob reached the client, `ensure!` within 100 ticks | fixed |
| differential_hostiles | `curse` | new: loops until the curse reached the client, `ensure!` within 2500 ticks | fixed |
| differential_living | `food_and_eating` | new: `ensure!` the ominous bottle's bad omen is in `data get entity Alpha active_effects` (the whole-entity answer is too long to read) | fixed |
| differential_maps | `framed_map_shows_its_marker` | doc comment only | was fine |
| differential_maps | `frame_marker_removed_when_the_frame_is_destroyed` (new) | existing assert: at least two map data lines were compared (a frame that never took the map sends none) | was fine |
| differential_online | `prevent_proxy_connections_sends_the_ip` | comment only; existing asserts compare the login outcome and profile | was fine |
| differential_projectiles | `pearl_relog` | new: pumps until the thrown pearl spawns, the saved pearl is restored and the impact teleports, bails after 30 s | fixed |
| differential_proxy | `bungee_forwarding_matches_paper` | existing asserts on the handshake outcome and the forwarded fields | was fine |
| differential_proxy | `proxy_protocol_matches_paper` (new) | existing asserts: every accepted case accepted and every closed case closed on both servers | was fine |
| differential_sculk | `shrieker_warden` | new: `require_lines` the `warden` spawn (the flag-15 metadata entry is now masked, with its reason) | fixed |
| differential_signed_chat | `signed_chat` | comment only | was fine |
| differential_spawning | `trial_spawner_saved_defaults`, `trial_spawner_sight_uses_visual_shapes`, `trial_spawner_equipment` | not touched: the trial spawner/omen tests are being fixed on `feat/v1-gaps-m3` | excluded |
| differential_statics | `painting_variant` | new: `require_lines` a painting spawn for each wall space. Finding: the 1x1 and 2x1 walls were out of the player's reach, so two of three spaces compared nothing; the player now stands at each wall. The variant metadata is dropped (its value is random, so whether it is sent at all is random) | fixed |
| differential_statics | `name_tag` (new) | new: `data get` proves the cow and the stand were renamed (`Bob`), the empty tag replaced it, and creative renamed to `Kim` | fixed |
| differential_statics | `armor_stand` | new: `data get ... equipment.head` / `equipment.mainhand` proves the helmet and then the sword were equipped and taken back (the whole-entity answer is too long to read) | fixed |
| differential_vehicles | `cart_loop` | new: `ensure!` all three carts have a motion line (the per-cart sequences could all be empty); settle ticks and the leading syncs are kept out of the run. Open flake: one motion line landed one step late on one server (`[run 23/1800]` vs `[run 22/1800]`, same value) | fixed (flake open) |
| differential_villages | `poi_memories` | new: `bail!` unless a villager slept before the stages are sampled | fixed |
| differential_villages | `sleep_and_outfit` | new: `ensure!` the villager lay down before the pose and bed rows are compared | fixed |
| differential_worlds | `flat_world_parity` | existing: every unexpected saved key is named; the empty `equipment` compound is tolerated only when Paper wrote it and Plank did not | was fine |
| spawning_e2e | `slimes_spawn_only_in_slime_chunks` | new: `assert!` the spawn-position sample is non-empty after the `at_spawn` filter | fixed |

## Docker runs

Groups run on cloud with `PROFILE=standard-x86-docker`: the 9 groups of the files where assertions
were added (53 tests), then the remaining 11 changed groups (58 tests, 57 passed), with failing
tests re-run alone. Open flakes, not vacuity (each is one record's timing, the compared values
are equal): `cart_loop` moved one motion line to the next step (`[run 23/1800]` vs
`[run 22/1800]`), and `projectiles_throws` put a thrown splash potion's spawn bundle one record
late (in the flight record's "before ticking_step" row on Paper instead of the throw row).

The full gate passed on cloud (`CARGO_EXIT=0`): fmt check, clippy `--workspace --all-targets`
with and without `plank-testkit/docker`, and `nextest run --workspace --no-fail-fast`
(7375 passed, 16 skipped).

## Commits

- `test(testkit): require_lines proves a differential window is not empty`
- `test(mobs): prove the hive, golem, creaking, warden and villager events happened`
- `test(spawning): only judge slimes first seen at a spawn position`
- `test(combat): prove the mace, fireball and ominous bottle events recorded lines`
- `test(block_entities): the omen conversion must be in the saved spawner state`
- `test(docker): prove the events a window compares, and stand within reach`
- `test(statics): place paintings within reach and drop the random variant metadata`
- `test(block_entities): compare the omen window as one masked record`
- `test(animals): build the golems with a player's pumpkin; diagnose the snow trail`
