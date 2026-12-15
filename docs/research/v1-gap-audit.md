# v1.0 survival gap audit

What is still missing for survival play at v1.0, feature by feature: the state of the code and
tests on this branch, the evidence (files), what a test against Paper would check, and a size.
Closed rows were small gaps fixed by this audit (the commit is named); M and L rows stay open
for scheduling.

Sizes: **S** is a contained change in one subsystem with a unit test (a day at most), **M**
touches several layers (a few days), **L** is a new subsystem or a broad rewrite (weeks).

Status: **Implemented** means the feature is there and tested; **Partial** means the main
behaviour works with named gaps; **Missing** means it does not exist.

The audit read the code and the tests, and ran the focused unit tests it added.

## Sleeping and the night skip

| Feature | Status | Evidence | What a test against Paper would check | Size |
|---|---|---|---|---|
| Bed use, sleep start and wake | Implemented | `crates/plank-app/src/game/player/sleep.rs` (bed rule and messages, occupied state, pose and sleeping position, sleep counter, wake on damage/leave/morning/death/disconnect); `crates/plank-game/src/living/respawn.rs` (`bed_rule`); app test `game/tests.rs::sleeping_in_a_bed_skips_the_night_and_wakes_everyone`; Docker `differential_sleep` | The bed's block updates, the player's teleport onto and off the bed, the pose and sleeping-position data, the action bar, the morning clock | S |
| Night skip | Implemented | `sleep.rs::tick_level_sleep` (`players_sleeping_percentage`, deep sleepers, clock moved to `wake_up_from_sleep`, everyone woken); the differential reads the daytime back | The skipped clock, the clock packet, the wake-up of every sleeper | S |
| Weather clear on skip | Implemented | `sleep.rs` resets the weather cycle when it rains and the `advance_weather` rule is on; `crates/plank-app/src/game/world_state/weather.rs` (`reset_cycle`: rain and thunder flags and timers); the app sleep test now asserts the cleared snapshot | The weather flags and timers after the skip (`/weather query` or the saved level data) | S |
| Phantom insomnia counter | Implemented | `crates/plank-app/src/game/player/rest.rs` and `spawning/phantom.rs` (the spawner reads the player's time since rest); `sleep.rs` resets it (and the statistic) when sleeping starts, as Paper does; the spawner's own next-attempt tick is not reset, matching Paper | The `time_since_rest` statistic after sleeping (the app test asserts the in-memory counter) | S |
| `sleep_in_bed` statistic | Implemented (this audit) | `crates/plank-game/src/stat.rs` (`custom::SLEEP_IN_BED`), awarded in `sleep.rs`; the app sleep test counts four sleeps | The statistic file and the `award_stats` packet after sleeping | S |
| `slept_in_bed` advancement trigger | Implemented | `sleep.rs` triggers it; `crates/plank-app/src/game/advancements.rs` maps it | The advancement toast/chat after a first sleep | S |
| Stand-up search | Implemented (this task) | `sleep.rs::stand_up_position` now calls `living::respawn::bed_stand_up`, the full `AbstractBedBlock.findStandUpPosition`: the surround and above offsets, the bunk-bed branch, collision shapes and entity boxes, dangerous blocks and `invalid_spawn_inside`; unit test `the_wake_search_uses_the_full_vanilla_offsets`; Docker `differential_sleep` | Where the player is put after waking when the first offset is blocked by a mob or a fence | M |
| Villager in an occupied bed | Implemented (this task) | `blocks/bed_spawn.rs::wake_sleeping_at`: a bed occupied by a sleeping mob wakes it (`stop_sleeping`) before the player sleeps in it; a bed another player occupies is still refused. Unit test `a_sleeping_villager_is_kicked_out_of_the_bed` (no Docker differential: a summoned sleeping villager is woken by its brain on Paper before the bed use, so the lab cannot hold it asleep) | The villager leaving when a player sleeps in its bed | M |
| Sleep timer saved across a restart | Implemented (this task) | `Player::write_sleeping` writes `SleepingX/Y/Z` (only while sleeping) into the saved document and `/data get entity`; `sleep_info` restores the bed and the sleeping pose on join, with the sleep counter at 0 (it is not saved, as in vanilla); the initial tracked data carries the pose and bed. Unit test `a_sleeping_player_reloads_in_their_bed` and the save assertions in `sleeping_in_a_bed_skips_the_night_and_wakes_everyone` (no Docker differential: a restart mid-sleep is not scriptable in the lab) | A player who restarts still lying in the bed | M |

## Armor stands

| Feature | Status | Evidence | What a test against Paper would check | Size |
|---|---|---|---|---|
| Placement from the item (and dispenser) | Implemented | `crates/plank-game/src/entity/static_entity/place.rs::use_armor_stand` (snap to the block below, 45-degree yaw, free box, sound), `armor_stand.rs::dispense_stand`; `rules_tests.rs::placing_a_stand_snaps_the_yaw_and_needs_room` | The placed position, rotation, sound and the `entity_place` game event | S |
| Equipment by click height | Implemented | `armor_stand.rs::interact`/`clicked_slot` (disabled slots, arms, creative copy, swap); `rules_tests.rs::stand_slot_follows_the_click_height`, `stand_hands_need_arms_and_disabled_slots_refuse`; Docker `differential_statics::armor_stand` | The `set_equipment` packets and the hand's item after each click | S |
| Breaking, wobble and drops | Implemented | `armor_stand.rs::hurt` (first hit wobbles, a second within five ticks breaks, creative at once, explosions, fire); `rules_tests.rs::stand_wobbles_then_breaks_and_drops_its_gear`, `creative_players_break_stands_at_once`, `explosions_break_stands_and_invisible_ones_resist_attacks` | The entity event 32, the removed entity, the dropped stand and gear | S |
| Gravity and block friction | Implemented | `armor_stand.rs::tick`; `rules_tests.rs::stand_falls_to_the_ground` | The fall's position sync until it rests | S |
| Poses changed in play | Implemented (this audit) | `static_entity.rs` sends `Pose.*`; `/data merge entity` re-decodes the stand and the tracker compares every value each pass; tests `data.rs::armor_stand_pose_merges_and_reads_back` and `static_view/tests.rs::a_changed_armor_stand_pose_is_sent`. Vanilla Java survival has no non-command way to pose a stand either | The `set_entity_data` of the pose after `/data merge entity` | S |
| Name tags on stands | Implemented (this task) | `entity/name_tag.rs` (`name_of`: the `custom_name` component as stored NBT, only on a name tag; `apply`: names a mob, which becomes persistent, or an armor stand, writing its stored `CustomName`), called by `combat/handlers.rs` for mobs and stands (`name_tag_on`: the data slot and the hand; creative keeps the tag); Docker `differential_statics::name_tag` | The stand's custom name and the consumed tag | M |
| Equipment attribute modifiers re-synced | Implemented (this task) | `static_view::equipment_changes` compares the stand's recomputed attribute map with the last one sent (`EntityBase::last_attributes`) and encodes the changed syncable instances; unit test `a_stand_equipment_change_resyncs_attributes`; Docker `differential_statics::armor_stand` (helmet and sword equipped and removed) | The `update_attributes` after equipping a modifier item | M |
| Paper's armor stand events | Missing | No `ArmorStandManipulateEvent`; the generic interact event is raised (`combat/handlers.rs::interact_static`) | A plugin cancelling the event | M |

## Paintings

| Feature | Status | Evidence | What a test against Paper would check | Size |
|---|---|---|---|---|
| Placement and variant choice | Implemented | `place.rs::use_hanging`/`choose_variant` (a wall only, the largest placeable variant that fits, one of the equals at random, the item's own variant winning); `rules_tests.rs::painting_takes_the_largest_variant_that_fits`, `painting_without_a_wall_is_consumed_without_effect`; Docker `differential_statics::painting_variant` | The placed variant and block, the `add_entity` data | S |
| Drops and breaking | Implemented | `hanging.rs::drop_item` (painting item unless creative, `entity_drops`), hurt by players, mobs, explosions | The dropped painting and the sound | S |
| `entity_data` from the item | Implemented (this audit) | `place.rs` merges the item's `entity_data` (id, UUID and position stripped) into the new entity; `rules_tests.rs::a_hanging_item_applies_its_entity_data` | The saved entity after placing from a creative item with `entity_data` | S |
| Support loss | Implemented | `hanging.rs::tick` checks survival every 101 ticks and discards with drops | The painting gone after its wall is removed | S |

## Item frames

| Feature | Status | Evidence | What a test against Paper would check | Size |
|---|---|---|---|---|
| Placement on any face, support and coexistence | Implemented | `place.rs::use_hanging`, `hanging.rs::survives`; `rules_tests.rs::frame_survives_only_with_support`, `two_frames_cannot_share_a_face`, `use_places_a_frame_and_consumes_one`; Docker `differential_statics::frame_use` | The `add_entity` (position, facing) and the consumed item | S |
| Filling, rotation and the comparator | Implemented | `hanging.rs::interact_frame`, `analog_output`, `frame_signal`; `rules_tests.rs::frame_takes_an_item_and_rotates` | The item data, the eight rotations and the comparator output | S |
| Breaking and drops | Implemented | `hanging.rs::hurt`/`drop_item` (item knocked out first, then the frame; fixed frames; creative takes nothing; `entity_drops`); `rules_tests.rs::hit_knocks_the_item_out_then_breaks_the_frame`, `creative_break_drops_nothing`, `fixed_frames_resist_survival_hits` | The dropped item and frame, the sounds | S |
| Map in a frame | Implemented (this task) | `crates/plank-app/src/game/map.rs::map_ticked_in_frame` and the 10-tick frame period in `entities/mod.rs`; the marker is dropped when the map leaves by interaction or a hit (`combat/handlers.rs::hurt_static`, commit `f34b672b`) and now when the frame leaves the level for any reason, a chunk unload included (`Maps::forget_frame_markers`, from the removal event and the chunk unload path; Paper removes it on unload too, checked with a temporary differential); Docker `differential_maps::frame_marker_removed_when_the_frame_is_destroyed` | The map data sent after the frame is broken by each cause | M |
| `entity_data` from the item | Implemented (this audit) | Same merge as paintings (`place.rs`) | The saved frame after placing with `entity_data` | S |
| Paper's hanging events | Missing | No `HangingBreakEvent`/`HangingPlaceEvent`; only the generic interact event | A plugin cancelling a break or a place | M |

## Beacons

| Feature | Status | Evidence | What a test against Paper would check | Size |
|---|---|---|---|---|
| Pyramid levels | Implemented | `crates/plank-game/src/block_entity/beacon.rs::update_base` (four layers against `minecraft:beacon_base_blocks`); `beacon/tests.rs::pyramid_levels_from_the_base_tag` | `Levels` in the saved block entity for each pyramid height | S |
| Effects | Implemented | `beacon.rs::apply_effects` (range `levels * 10 + 10`, Paper's custom range, duration `(9 + 2 × levels) × 20`, amplifier 1 when the primary and secondary match at four levels, the secondary at amplifier 0 otherwise); `beacon/tests.rs::ticker_activates_with_a_pyramid_and_gives_powers`, `effects_reach_players_in_range` | The effect packets for players inside and outside the range | S |
| Beam | Implemented | `beacon.rs::scan` (ten-block steps, stained glass sections, averaged colours, damping, bedrock exception, activation/deactivation sounds); `beacon/tests.rs::beam_colours_and_average`; Docker `differential_block_entities::block_entities_beacon` | The beam block entity packets and sounds | S |
| Menu selection | Implemented | `crates/plank-game/src/menu/beacon.rs`, `beacon.rs::validate_effects`/`set_effects` (payment, level rules, stored pair, power-select sound); `menu/beacon/tests.rs`. Not compared with Paper | The menu's container data and the block entity after choosing a power | M |

## Conduits

| Feature | Status | Evidence | What a test against Paper would check | Size |
|---|---|---|---|---|
| Frame and activation | Implemented | `crates/plank-game/src/block_entity/conduit.rs::update_shape` (the 3×3×3 water, the 24 ring blocks in `minecraft:conduit_effect_block`, 16 active, 42 hunting); `conduit/tests.rs::frame_needs_water_and_prismarine` | The activate/deactivate sounds and the effect strength for each frame size | S |
| Conduit Power | Implemented | `conduit.rs::apply_effects` (range `size / 7 × 16`, players in water or rain); `conduit/tests.rs::effects_reach_wet_players_in_range`. The underwater breathing and sight are the client's from the effect | The effect packet for wet players inside and dry players | S |
| Attack | Implemented | `conduit.rs::update_destroy_target`/`select_new_target`/`update_and_attack_target` (a hostile in water within eight blocks, 4 magic damage, sounds, the saved `Target` UUID); `conduit/tests.rs::hunting_conduit_targets_and_hurts_a_wet_monster`; Docker `differential_block_entities::block_entities_conduit` | The hurt, the target sound and the saved target | S |

## Vaults

| Feature | Status | Evidence | What a test against Paper would check | Size |
|---|---|---|---|---|
| Saved config, shared and server data | Implemented | `crates/plank-game/src/block_entity/vault.rs` (`VaultConfig`, `VaultSharedData`, `VaultServerData` codecs); `vault/tests.rs::config_defaults_and_codec`, `trial_chamber_tables_decode` | The saved compound of a placed vault | S |
| Reward state machine | Implemented | `vault.rs::ticker`/`VaultState::tick_and_get_next` (activation by connected players, unlocking, one ejected item per visit, level events 3015–3017, shutter sounds, display item cycle); `vault/tests.rs::state_machine_activates_with_a_nearby_player`, `unlocked_vault_ejects_its_reward`; Docker `differential_block_entities::block_entities_vault` | The block state, the level events and the ejected items | S |
| Key insert and per-player reward | Implemented | `vault.rs::try_insert_key` (key match, the rewarded-player list, loot with the tool and luck, the random sequence, creative keeps the key) and `has_rewarded_player`; `vault/tests.rs::key_unlocks_and_rewards_once` | A second key from the same player refused, a second player rewarded | S |
| Ominous vaults | Implemented | The block's `ominous` state drives the level events (3015/3016 with the ominous flag) and the display; the block entity's `config` carries the ominous key item and reward table a structure places, so an ominous trial key opens it for the ominous reward; Docker `differential_block_entities::block_entities_ominous_vault` (the ejected items and the saved data match Paper) | An ominous vault's different rewards | M |
| Use consumes the click | Partial | `known-differences.md` tier-2 block details: a vault use that does nothing does not consume the interaction | Whether the held item is used after clicking a vault | S |

## Trial spawners

| Feature | Status | Evidence | What a test against Paper would check | Size |
|---|---|---|---|---|
| Saved state and configuration | Implemented | `crates/plank-game/src/block_entity/trial_spawner.rs` (`TrialSpawner::decode`/`encode`, registry and inline configs, lenient fields); `trial_spawner/tests.rs` | The saved compound of a configured spawner | S |
| Spawn waves | Implemented | `trial_spawner.rs::tick_active` (totals and simultaneous counts per extra player, tracked mobs, spawn timing, level events 3011/3012, the spawn hook); Docker `differential_spawning::trial_spawner_spawns` | The spawned types and counts, the block state sequence | S |
| Rewards and per-player ejection | Implemented | `trial_spawner.rs::tick_ejecting` (one reward per detected player, the weighted table drawn once, the loot sequence) and the detected-player list | Which player gets which reward, the ejected items | S |
| Spawn placement and line of sight | Implemented (this task) | `trial_spawner.rs::spawn_mob` and the player detection use `interaction/clip.rs::clip_visual` (`ClipContext.Block.VISUAL`: outline shapes, empty for the glass family); unit test `m11b_trial_spawner_spawn_sight_uses_visual_shapes`; Docker `differential_spawning::trial_spawner_sight_uses_visual_shapes` | A spawn behind glass | M |
| Equipment tables | Implemented (this task) | `trial_spawner.rs::equip_mob` rolls the spawn data's `equipment` table with its loot sequence and puts each stack in its slot (the equippable component's, else the main hand), setting the table's drop chances; unit test `m11b_trial_spawner_equipment_table_equips_the_mob`; Docker `differential_spawning::trial_spawner_equipment` (the equipped mob's spawn packets match Paper) | A spawned mob's equipment | M |
| Saved defaults | Implemented | The codec round trip omits default-valued fields; the strict Docker test `differential_spawning::trial_spawner_saved_defaults` compares the saved compound with Paper's (it passes) | The saved compound after `/setblock` with explicit defaults | S |
| Ominous spawners and omens | Implemented (this task) | A player the spawner sees with trial omen, or with bad omen (converted to a trial omen of 15 minutes per level), makes it ominous: the block state, level events 3020 at the spawner and at the player's eyes, the wave discarded with its preserved equipment, the ominous config and its item spawner cooldown (`apply_ominous`/`resetAfterBecomingOminous`); the player's omen change is queued as `world::OmenUpdate` and applied by the application; unit tests `m11_bad_omen_turns_the_trial_spawner_ominous`, `m11_trial_omen_turns_the_trial_spawner_ominous`, `m11_becoming_ominous_resets_the_wave`; Docker `differential_block_entities::block_entities_trial_spawner_omen`. The ominous item spawner is now dispensed: the active ominous spawner draws the ominous item table with the position-seeded random every tick, places a `minecraft:ominous_item_spawner` above a nearby mob or player when its 160-tick cooldown ends, and that entity shoots its projectile item down (or drops a plain item) after 60 to 120 ticks; unit tests `m11b_ominous_item_spawner_holds_and_shoots_its_item`, `m11b_ominous_item_spawner_drops_a_plain_item`, `m11b_ominous_item_spawner_is_placed_above_a_mob_in_open_air`; Docker `differential_block_entities::block_entities_ominous_item_spawner` (the dispensed item data and the saved spawner). The omen differential spawns a real wave (an explicit spawn position: the servers do not share the level random's state) | A trial spawner turned ominous by a bad omen and its ominous wave | L |
| Display entity constructor draws | Missing | The next-spawn display entity is not built. Vanilla's server builds it once per block entity on the first inactive tick (`TrialSpawnerStateData.getOrCreateDisplayEntity` from `TrialSpawnerState.tickAndGetNext`) and never drops it on a config or spawn-data change; its draws are the entity's own unseeded `this.random` plus a few `level.getRandom()` calls (for example the parrot's variant in its constructor), and Plank's construction maps the per-entity draws to the shared entity random, so mirroring it needs those level-random call sites ported first | The level random's draw sequence | S |

## Other survival items the docs list as open

| Feature | Status | Evidence | What a test against Paper would check | Size |
|---|---|---|---|---|
| Haste, Mining Fatigue and Conduit Power on dig speed | Implemented (this audit) | `crates/plank-game/src/living/effects/behaviour.rs::dig_speed_multiplier` existed and was tested but nothing applied it; `interaction/destroy_speed.rs::DigConditions::effect_factor` now scales the speed and `plank-app/src/game/interaction/mod.rs::digger_of` fills it from the player's effects; unit test `status_effects_scale_the_destroy_speed` | The ticks to break a block with each effect | S |
| Saved world border | Implemented | `crates/plank-anvil/src/level/saved_data.rs` reads and writes every border setting (`read_border`/`write_border`), used by the level and `/worldborder`; the known-differences row saying the saved border is untouched is stale | The border after a restart and the packets sent for it | S |
| Exploration maps locate structures | Missing | `crates/plank-game/src/village/merchant.rs` has no nearest-structure search for `exploration_map`; map offers needing one are unavailable | The cartographer's map trade target | M |
| Dispenser equipment on mobs and players | Missing | `known-differences.md` dispensers: only stands take equipment | A dispenser equipping a zombie and a player | M |
| Projectile details around sleeping owners | Missing | `known-differences.md` projectile details: sleeping owners are not handled | A projectile hitting a sleeping player | M |
| Name tags on entities | Implemented (this task) | The same `entity/name_tag.rs` path names any stored living entity (mobs and stands) from the `custom_name` component, sets a mob's persistence and consumes the tag outside creative; Docker `differential_statics::name_tag` | Naming a mob or a stand | M |

## What this audit closed

Commits on `audit/v1-gaps`:

- `feat(sleep): award the sleep_in_bed statistic and cover the weather reset`
- `fix(maps): drop a framed map's marker when a hit removes it`
- `test(statics): cover armor stand poses changed by data merge`
- `feat(dig): apply the Haste, Conduit Power and Mining Fatigue speed factor`
- `feat(statics): apply an item's entity_data to placed frames and paintings`

The M rows closed on `feat/v1-gaps-m` (the same audit): `fix(dig): apply haste and mining
fatigue as two sequential f32 factors`, `feat(entities): name living entities with a name tag`,
`fix(maps): forget a destroyed frame's map markers`, `feat(sleep): use the full vanilla
stand-up search when waking`, `feat(sleep): wake a sleeping villager when a player takes its
bed` and `feat(statics): re-sync an armor stand's attributes when its equipment changes`.

Every closed item has a focused unit test. The Docker differentials that already cover these
subsystems (`differential_sleep`, `differential_statics`, `differential_maps`,
`differential_block_entities`) were left as they were, except that the map marker removal and
`entity_data` merges have no observable packet of their own to compare (the map removal sends
no map update until the map is held again; the entity data shows only in saved data), so their
evidence is the unit tests.
