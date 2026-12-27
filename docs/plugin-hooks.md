# Plugin hooks catalogue

The hook points of [ADR 0022](adr/0022-plugin-hooks-and-events.md): every Paper event of a
mechanic Plank has, with its Plank hook id, whether it can be cancelled, what a hook may change,
and where it is (or will be) asked. The API is `plank_game::hooks` (`GameHooks`, `Decision`,
`Observed`, `HookId`); the plugin channels are `plank_ports::PluginHost`.

Rules for new mechanics (ADR 0022): add the row in the same package as the mechanic, put the
hook where Paper fires its event, roll a cancel back to what Paper sends the client, and emit the
post-event (into the outbox when it happens inside the rules).

Columns: **Cancel** says whether `Decision::Cancel` is honoured; **Modify** is the type of
`Decision::Modify`; **Post-event** is the `Observed` variant.

## M11e: villages and raids

M11e adds the following hook points to `GameHooks`; existing spawn, breeding and transform
hooks also serve village mechanics. These are domain hooks, not a claim that every Paper
plugin event has an equivalent payload.

| Paper event | Hook id | Effect |
|---|---|---|
| `VillagerAcquireTradeEvent` | `villager.acquire_trade` | Cancel drops the offer; recipe replacement is not supported |
| `VillagerReplenishTradeEvent` | `villager.replenish_trade` | Cancel skips replenishment; the bonus can be changed |
| `VillagerCareerChangeEvent` | `villager.career_change` | Cancel or change the profession |
| `RaidTriggerEvent` | `raid.trigger` | Cancel prevents the raid |
| `RaidSpawnWaveEvent`, `RaidFinishEvent`, `RaidStopEvent` | `raid.spawn_wave`, `raid.finish`, `raid.stop` | Observed raid lifecycle |
| `BellRingEvent`, `BellResonateEvent` | `bell.ring`, `bell.resonate` | Cancel the ring or replace resonance targets |
| `TradeSelectEvent`, `PlayerTradeEvent` | `inventory.trade_select`, `player.trade` | Cancel selection or purchase; purchase can modify its offer and flags |

## Wired

| Paper event | Hook id | Cancel | Modify | Post-event | Where |
|---|---|---|---|---|---|
| `AsyncPlayerPreLoginEvent` | `player.pre_login` | yes | refusal reason | none | `plank-app` `frontend.rs`, `LoginGate::login`, after authentication and before the admin lists |
| `PlayerJoinEvent` | `player.join` | no | join message (`None`: none) | `Joined` | `game/chat.rs` `announce_join`, before the join message |
| `PlayerQuitEvent` | `player.quit` | no | left message (`None`: none) | `Quit` | `game/chat.rs` `announce_quit`, before the left message |
| `AsyncChatEvent` | `player.chat` | yes | message text | `ChatSent` | `game/chat.rs` `handle_chat`, after the secure chat checks, before the log line |
| `PlayerCommandPreprocessEvent` | `player.command` | yes | command line | `CommandRun` | `game/commands/dispatch.rs` `run_player_command`, before the log line |
| `BlockBreakEvent` | `block.break` | yes | `BreakChange { drop_items }` | `BlockBroken` | `plank-game` `interaction/dig.rs` `destroy_block`, after the adventure and creative-sword checks |
| `BlockPlaceEvent`, `BlockMultiPlaceEvent` | `block.place` | yes | none | `BlockPlaced` | `plank-game` `interaction/place.rs` `place_block_item`, on the captured writes before the replay |
| `PlayerInteractEvent` (`RIGHT_CLICK_BLOCK`, `RIGHT_CLICK_AIR`) | `player.interact` | yes | none | none | `game/interaction/use_item_on.rs` `use_on_block`, `use_item.rs` `handle_use_item` |
| `EntityDamageEvent` (and its `ByEntity` / `ByBlock` forms) | `entity.damage` | yes | amount of the step | `Damaged` | `plank-game` `living/damage.rs` `deal`, past the damage-cooldown gate |
| `PlayerDeathEvent` | `player.death` | no (see gaps) | `DeathChange { message, keep_inventory, experience }` | `Died` | `game/player/death.rs` `player_died_from`, before any of the death |
| `PlayerDropItemEvent` | `player.drop_item` | yes | none | `ItemDropped` | `game/entities/drops.rs` `drop_from_player`, after the swing and the item's motion |
| `PlayerAttemptPickupItemEvent`, `EntityPickupItemEvent` | `player.pickup_item` | yes | none | `ItemPickedUp` | `game/entities/item.rs` `touch_items`, at the pickup gate |
| `PlayerRegisterChannelEvent`, `PlayerUnregisterChannelEvent` | (no hook) | no | none | `ChannelRegistered`, `ChannelUnregistered` | `game/channels.rs` |
| `InventoryOpenEvent` | `inventory.open` | yes | none | none | `game/containers.rs` `open`, for an entity container (`Target::Entity`: a chest boat, a chest or hopper minecart), after the window id is spent and before the menu is sent |

### What a cancel shows the client (Paper, from its code)

No Paper test plugin runs these cancels yet (ADR 0022); each row is what Paper's code sends,
and the `RecordingHooks` tests check Plank against it.

| Hook id | Paper after a cancel | Plank |
|---|---|---|
| `player.pre_login` | login disconnect with the event's kick message | the same; a plain `Cancel` refuses with an empty reason |
| `player.chat` | nothing is broadcast or logged | the same |
| `player.chat` (changed) | the chat goes out with the new text as the unsigned content, the signed body unchanged | the same |
| `player.command` | nothing runs, nothing is logged; the spam counter still counts the line | the same |
| `block.break` | the block stays; the acknowledgement resends it and the block entity data follows | `block_update`, then the acknowledgement at once and the block entity data (the D23 path) |
| `block.place` | every captured state reverted (`revertPlace`: clients, known shape, no drops, no `onPlace`, no block-entity side effects, no POI), the held slot resent (`forceHeldSlot`), the use fails: no sound, no sign editor, the stack kept | the same, then the handler's two `block_update`s |
| `player.interact` (block) | no use; the whole inventory resent (`updateInventory`); a door's other half and a cake's health are corrected | no use; the whole inventory and the two `block_update`s of the handler (the door half and cake corrections are a gap) |
| `player.interact` (air) | no use; the whole inventory resent | the same |
| `entity.damage` | `hurtServer` answers false with nothing changed (no cooldown, no events) | the same |
| `player.drop_item` | the item is not added; it goes back into the empty hand, onto a similar hand stack when one item was thrown, else wherever it fits; the next broadcast resyncs the slot | the same (the item entity's id is not drawn) |
| `player.pickup_item` | the item stays on the ground | the same |

## M11a: mobs

The mob hooks exist in `GameHooks` (allowing defaults) and `RecordingHooks`; each owner package
wired its row; every row was checked at the M11a close against its call site. Each hook is asked through
`hooks.ask(..)` in Paper's place, and its post-event goes through `WorldContext::observe`. A
cancel rolls back what Paper rolls back; draws already made stay made. Ids shared with rows of
the planned tables below (`entity.combust`, `entity.interact`, `projectile.launch`,
`player.bucket_fill`, `player.egg_throw`) get their mob points here; their other points stay
planned.

| Paper event | Hook id | Cancel | Modify | Post-event | Status | Owner, point |
|---|---|---|---|---|---|---|
| `CreatureSpawnEvent` | `entity.spawn` | yes: the entity and its passengers are discarded before adding | none | `EntitySpawned` | Wired | MB, `entity/mob/spawn.rs` `add_mob`, after `finalizeSpawn` |
| `EntityTargetLivingEntityEvent` | `entity.target` | yes: target unchanged, `set_target` returns false | `Option<EntityRef>` (validated again) | `TargetChanged` | Wired | GS, `MobCtx::set_target` through `goal::set_target` (no event when unchanged) |
| `EntityDeathEvent` (non-player) | `entity.death` | yes: alive again, queue cleared, health = max | `EntityDeathChange { experience, keep, play_sound }` | `EntityDied` | Wired | LT, `entity/mob/death.rs` `die`, step 4 of Paper's death order |
| `EntityBreedEvent` | `entity.breed` | yes: love reset, no child (its draws stay) | experience | `Bred` | Wired | GL, `entity/mob/breeding.rs` `spawn_child` |
| `EntityEnterLoveModeEvent` | `entity.enter_love_mode` | yes: not in love (the food is already used) | love ticks | none | Wired | GL, `breeding.rs` `set_in_love` |
| `PlayerToggleEntityAgeLockEvent` | `player.toggle_age_lock` | yes: nothing changes | none | none | Wired | GL, the age lock in `breeding.rs` |
| `EntityTransformEvent` | `entity.transform` | yes: no conversion, timer reset | none | `Transformed` | Wired | ZS, `entity/mob/convert.rs` `convert_to` |
| `EntityCombustEvent`, `EntityCombustByEntityEvent` | `entity.combust` | yes: no fire | seconds | none | Wired | LT sunburn (`entity/mob/tick.rs`); DR the burning zombie's ignite (`entity/mob/attack.rs`) |
| `EntityDropItemEvent` | `entity.drop_item` | yes: the item is not added | none | `ItemDroppedByEntity` | Wired | CC eggs and scutes (`kinds/chicken.rs`, `kinds/armadillo.rs`); ZS the pickup swap (`entity/mob/pickup.rs`) |
| `EntityPickupItemEvent` (mob) | `entity.pickup_item` | yes: the item stays | none | `ItemPickedUpByEntity` | Wired | ZS, `pickup.rs` `equip_item_if_possible`; FO, the fox's mouth (`kinds/fox.rs`) (asked only when vanilla accepts; forcing is a gap) |
| `EntityBreakDoorEvent` | `entity.break_door` | yes: the door stays, the goal restarts | none | none | Wired | GL, `BreakDoorGoal::tick` (`entity/ai/goal/door.rs`) |
| `EntityInteractEvent` (turtle egg) | `entity.interact` | yes: retried next tick | none | none | Wired | GL, `RemoveBlockGoal` (`entity/ai/goal/block.rs`) |
| `EntityShootBowEvent` | `entity.shoot_bow` | yes: arrow discarded, no sound | none | none | Wired | ZS, the skeleton's shot (`entity/projectile/mob_shot.rs`), before `projectile.launch` |
| `ProjectileLaunchEvent` | `projectile.launch` | yes: arrow removed | none | none | Wired | ZS, mob shots only (`mob_shot.rs`) |
| `EntityPathfindEvent` | `entity.pathfind` | yes: that target is dropped | none | none | Wired | NV, `create_path` after the same-path shortcut (`entity/ai/navigation`) |
| `EntityJumpEvent` | `entity.jump` | yes: `jumping` cleared | none | none | Wired | LT, the ground jump of `aiStep` (`tick.rs`) |
| `PlayerInteractEntityEvent` | `player.interact_entity` | yes: no use; metadata, equipment and leash resent | none | none | Wired | TK, the interact dispatch in `plank-app` |
| `PlayerBucketFillEvent` (milking) | `player.bucket_fill` | yes: bucket kept, inventory resent | none | none | Wired | CC, the cow's interact (`kinds/cow.rs`) |
| `PlayerEggThrowEvent` | `player.egg_throw` | no | `HatchChange { hatching, count, entity_type }` | none | Wired | CC, the egg hit (`entity/projectile/throwable.rs`) |
| `EntityRemoveEvent` | (no hook) | n/a | n/a | `EntityRemoved` | Wired | MB, `remove_entity` for mobs |
| `PlayerLeashEntityEvent` | `entity.leash` | yes: not attached, the lead is kept | none | none | Wired | LD, `entity/mob/leash.rs` `interact`, `bind_player_mobs` and `interact_knot` |
| `EntityUnleashEvent`, `PlayerUnleashEntityEvent` | `entity.unleash` | yes: the leash stays (ignored when the holder or the leashed entity is gone) | `bool`: whether a lead drops | none | Wired | LD, `entity/mob/leash.rs` `drop_leash` |
| `TurtleGoHomeEvent` | `entity.turtle_go_home` | yes: the goal does not start | none | none | Wired | TT, `kinds/turtle/goals.rs` `GoHome::can_use` |
| `TurtleStartDiggingEvent` | `entity.turtle_start_digging` | yes: the dig does not start | none | none | Wired | TT, `kinds/turtle/goals.rs` `LayEgg::tick` |
| `TurtleLayEggEvent` | `entity.turtle_lay_egg` | yes: no egg placed (the laying still ends and love starts) | egg count | none | Wired | TT, `kinds/turtle/goals.rs` `LayEgg::tick` |
| `EntityFertilizeEggEvent` | `entity.fertilize_egg` | yes: no egg flag (the breed bookkeeping already ran) | none (the experience is a gap) | none | Wired | TT, `kinds/turtle.rs` `on_bred` |
| `SkeletonHorseTrapEvent` | `entity.skeleton_horse_trap` | yes: the horse stays trapped and spawns nothing | none | none | Wired | HC, `kinds/skeleton_horse/trap.rs` `tick` |

## M11b WPS: witch, pig and sheep

| Paper event | Hook id | Cancel | Modify | Post-event | Status | Owner, point |
|---|---|---|---|---|---|---|
| `EntityChangeBlockEvent` (sheep grazing) | `entity.change_block` | yes; asked even with `mob_griefing` off, starting cancelled (`EntityChangeBlock::cancelled`) | `bool`: whether the block changes | none | Wired | WPS, `EatBlockGoal::tick` (`entity/ai/goal/eat_block.rs`); the sheep eats either way |
| `PlayerShearEntityEvent` (sheep) | `player.shear_entity` | yes: the interaction passes, nothing sheared, shears undamaged | none (custom drops are a gap) | none | Wired | WPS, `kinds/sheep.rs` `interact`, after the drops are rolled |
| `BlockShearEntityEvent` | `block.shear_entity` | yes: that mob is not sheared and the dispenser goes on to the next one in front, shears undamaged | none (custom drops are a gap) | none | Wired | each species' `shear_for_dispenser`, after the drops are rolled |
| `SheepDyeWoolEvent` | `entity.sheep_dye_wool` | yes: passes (the dye sound already played), the dye is kept | dye id | none | Wired | WPS, `kinds/sheep.rs` `dye` |
| `SheepRegrowWoolEvent` | `entity.sheep_regrow_wool` | yes: `ate` does nothing (no regrowth, no lamb growth) | none | none | Wired | WPS, `kinds/sheep.rs` `ate` |
| `WitchReadyPotionEvent` | `entity.witch_ready_potion` | yes: an empty hand is "drunk" for 0 ticks (sound and slowdown kept) | none (another potion is a gap) | none | Wired | WPS, `kinds/witch.rs` `start_drinking` |
| `WitchConsumePotionEvent` | `entity.witch_consume_potion` | yes: no effect (the potion is gone) | none | none | Wired | WPS, `kinds/witch.rs` `finish_drinking` |
| `WitchThrowPotionEvent` | `entity.witch_throw_potion` | yes: no potion, no throw sound | none | none | Wired | WPS, `kinds/witch.rs` `perform_ranged_attack`, before `projectile.launch` |

Planned with their points written down (the hook lands with the next package that touches the
mechanic): `entity.move` (the end of `aiStep`, LT's travel call; only with subscribers),
`entity.potion_effect` (husk hunger at the `living/effects` add), `entity.knockback`
(`living/knockback.rs`), `entity.resurrect` (mob totems, `check_totem`),
`entity.regain_health`, `entity.air_change`.

## M11b: spawning and the new species

The spawn hooks of [ADR 0024](adr/0024-natural-spawning-and-despawning.md) and those of the
fifteen M11b species. Each call site was checked against the code at the M11b close. Cancels
roll back what Paper rolls back; draws already made stay made. Spawn reasons stay distinct:
`Natural`, `ChunkGen`, `Spawner`, `TrialSpawner`, `SpawnerEgg`, `DispenseEgg`, `Mount`,
`SlimeSplit`, `Explosion`, `Bucket`.

| Paper event | Hook id | Cancel | Modify | Post-event | Status | Owner, point |
|---|---|---|---|---|---|---|
| `PreCreatureSpawnEvent` | `entity.pre_spawn` | yes, as `PreSpawnDecision`: cancel skips the candidate (the pack goes on), abort ends the position; both charge the owners' backoff | none | none | Wired | NP, `entity/mob/natural.rs` `spawn_category_for_position`, after the pack's entry is drawn and before any check or construction; SP, `block_entity/spawner.rs` `run_batch` (cancel skips the member and resets the delay, abort ends the batch) |
| `CreatureSpawnEvent`, `SpawnerSpawnEvent`, `TrialSpawnerSpawnEvent` | `entity.spawn` | yes: the entity and its passengers are discarded | none | `EntitySpawned` | Wired | the M11a point (`entity/mob/spawn.rs` `add_mob`), now reached with reasons `Natural`, `ChunkGen` (`game/spawning/chunk_gen.rs`), `Spawner`, `TrialSpawner`, `SpawnerEgg`, `DispenseEgg`, `Mount` (jockeys), `SlimeSplit` and `Bucket` |
| `EntityRemoveEvent` (cause `DESPAWN`) | (no hook) | n/a | n/a | `EntityRemoved` | Wired | DS, `entity/mob/despawn.rs` `check_despawn` through `remove_mob`; not cancellable, as in Paper |
| `EntityTeleportEvent` | `entity.teleport` | yes: the teleport fails | the destination (not validated again) | none | Wired | ES, `kinds/enderman.rs` `teleport_to` |
| `EntityChangeBlockEvent` (enderman) | `entity.change_block` | yes; starts cancelled with `mob_griefing` off | `bool`: whether the block changes | none | Wired | ES, `kinds/enderman.rs` `change_block` (pick-up and placement); the sheep's point is above |
| `EndermanEscapeEvent` | `entity.enderman_escape` | yes: the enderman stays | none | none | Wired | ES, `kinds/enderman.rs` `try_escape` (reasons runaway, indirect, critical hit, stare, drown) |
| `EndermanAttackPlayerEvent` | `entity.enderman_attack_player` | yes: refuses; starts cancelled when the player does not stare | `bool`: whether the player angers it | none | Wired | ES, `kinds/enderman.rs` `is_being_stared_by` |
| `SlimeSplitEvent` | `entity.slime_split` | yes (or a count of 0 or less): no children | the number of children | none | Wired | ES, `kinds/slime.rs` `split_on_remove`; the children's adds then ask `entity.spawn` with `SlimeSplit` |
| `SlimeTargetLivingEntityEvent`, `SlimeSwimEvent`, `SlimeWanderEvent`, `SlimeChangeDirectionEvent` | `entity.slime_pathfind` | yes: the goal stops (a new direction keeps the old one) | the new direction's yaw | none | Wired | ES, `kinds/slime.rs` (the goals' `ask` and `ask_value`) |
| `ExplosionPrimeEvent` (creeper) | `entity.explosion_prime` | yes: the fuse restarts and the creeper is no longer ignited | the radius and the fire flag | none | Wired | CS, `kinds/creeper.rs` `explode` |
| `CreeperIgniteEvent` | `entity.creeper_ignite` | yes: the flag stays | `bool`: the value to set | none | Wired | CS, `kinds/creeper.rs` `ignite` |
| `BatToggleSleepEvent` | `entity.bat_toggle_sleep` | yes: the bat stays as it is (no wake-up sound) | none | none | Wired | BJ, `kinds/bat.rs` `toggle_allowed` |
| `PlayerBucketEntityEvent` | `player.bucket_entity` | yes: fish and bucket kept, the hand and the fish are resent | none (the bucket item cannot be replaced) | none | Wired | FI, `kinds/fish.rs` `bucket_pickup` |
| `PufferFishStateChangeEvent` | `entity.puffer_fish_state_change` | yes: the state stays, the inflate counter or deflate timer is held for the tick | none | none | Wired | FI, `kinds/pufferfish.rs` `change_state` |

The witch, shear and sheep rows (`entity.witch_ready_potion`, `entity.witch_consume_potion`,
`entity.witch_throw_potion`, `player.shear_entity`, `block.shear_entity`, `entity.sheep_dye_wool`,
`entity.sheep_regrow_wool`) are in [M11b WPS](#m11b-wps-witch-pig-and-sheep) above.
Not wired: Paper's `EntityDismountEvent` (the mount
seam has no events) and the spawner and trial spawner events that are not spawns.

## M11c1: lightning, piglins, phantoms and spellcasters

Hooks of [ADR 0025](adr/0025-hostile-mobs-and-lightning.md). Spawn reasons added: `Lightning`,
`Patrol`, `Jockey` and `SilverfishBlock`. Each call site was checked at the M11c1 close.

| Paper event | Hook id | Cancel | Modify | Status | Owner, point |
|---|---|---|---|---|---|
| `LightningStrikeEvent` | `weather.lightning_strike` | yes: no bolt is added | none | Wired | `entity/lightning.rs` |
| `CreeperPowerEvent` | `entity.creeper_power` | yes: the creeper stays uncharged | none | Wired | `kinds/creeper.rs` |
| `EntityZapEvent` | `entity.zap` | yes: the struck entity stays as it is | none | Wired | `kinds/pig.rs` |
| `BlockIgniteEvent` (lightning cause) | `block.ignite` | yes: no fire is placed | none | Wired | `entity/lightning.rs` |
| `PiglinBarterEvent` | `entity.piglin_barter` | yes: nothing is thrown, the admired item is gone | none (the outcome cannot be changed) | Wired | `kinds/piglin.rs` |
| `PhantomPreSpawnEvent` | `entity.phantom_pre_spawn` | yes, as `PreSpawnDecision`: cancel skips one phantom, abort stops the player's group | none | Wired | app `game/spawning/phantom.rs` |
| `EntitySpellCastEvent` | `entity.spell_cast` | yes: nothing is cast | none | Wired | `kinds/spellcaster.rs` |

## M11c2: bosses, the warden and sculk

Hooks of [ADR 0026](adr/0026-bosses-the-warden-and-sculk.md). Spawn reasons added: `BuildWither`
(a wither skull pattern) and `Triggered` (a shrieker's warden, which emerges). Decision B9 wires
no hook in M11c2: the Paper events below are catalogued for the package that exposes the API.

| Paper event | Hook id (planned) | Cancel | Modify | Point |
|---|---|---|---|---|
| `GenericGameEvent` | `world.post_game_event` | yes: no listener hears it | the radius | `world/game_event/dispatch.rs` `post_game_event` |
| `BlockReceiveGameEvent` | `block.receive_game_event` | yes: the block ignores it (starts cancelled when it would) | none | the vibration user's `can_receive` |
| `WardenAngerChangeEvent` | `entity.warden_anger_change` | yes: the anger stays | the new anger (0 to 150) | `kinds/warden_anger.rs`, an anger increase |
| `SculkBloomEvent` | `block.sculk_bloom` | yes: no cursor | the charge (0 to 1000) | `block_entity/sculk.rs`, the catalyst's new cursor |
| `EnderDragonChangePhaseEvent` | `entity.dragon_change_phase` | yes: the phase stays | the new phase | `kinds/ender_dragon/phases`, `set_phase` |
| `DragonEggFormEvent` | `block.dragon_egg_form` | yes: no egg | the new block state | app `game/end/fight.rs`, the first kill |
| `EnderDragonFireballHitEvent`, `EnderDragonFlameEvent`, `EnderDragonShootFireballEvent` | (none) | n/a | n/a | the breath cloud and the dragon fireball are not entities yet |

## M11d: passive mobs and vehicles

[ADR 0027](adr/0027-passive-mobs-pets-mounts-and-vehicles.md) adds live riding and leash
interactions. The wired leash, turtle and skeleton-horse trap hooks are listed in the M11a
table above; `inventory.open` also covers entity containers, as listed in the M10 table.
Those rows describe their cancellation and modification behavior; they do not imply that
every corresponding Paper event is exposed.

## Planned

Ids follow `<subject>.<verb>`. Each row names the point where the hook goes when the next package
touches the mechanic.

### Connection and players

| Paper event | Hook id | Cancel | Point |
|---|---|---|---|
| `PlayerLoginEvent` (bans, whitelist, full) | `player.login` | yes | `admin` `check_login` in the frontend and at join |
| `PlayerKickEvent` | `player.kick` | yes | `Player::kick` callers |
| `PaperServerListPingEvent` | `server.list_ping` | yes | `StatusProvider::status` |
| `PlayerRespawnEvent` | `player.respawn` | no (location changes) | `game/player/respawn.rs` |
| `PlayerChangedWorldEvent` | `player.changed_world` | no (post-event) | `game/player/dimension.rs` `change_level` |
| `PlayerTeleportEvent` (commands, ender pearls, end gateways) | `player.teleport` | yes | `/teleport`, pearl and gateway teleports |
| `PlayerPortalEvent`, `EntityPortalEvent` | `player.portal`, `entity.portal` | yes | `game/portal` |
| `PlayerMoveEvent` | `player.move` | yes | `game/player/movement.rs` after an accepted move (only forwarded to hosts that subscribe) |
| `PlayerToggleSneakEvent`, `PlayerToggleSprintEvent`, `PlayerToggleFlightEvent` | `player.toggle_sneak`, `player.toggle_sprint`, `player.toggle_flight` | yes | `tracking` input handling, `handle_player_abilities` |
| `EntityToggleGlideEvent` | `entity.toggle_glide` | yes | `start_fall_flying` |
| `PlayerGameModeChangeEvent` | `player.game_mode` | yes | `Player::change_game_mode` callers |
| `PlayerItemHeldEvent` | `player.item_held` | yes | `set_carried_item` |
| `PlayerSwapHandItemsEvent` | `player.swap_hands` | yes | the swap action in `inventory::handlers` |
| `PlayerBedEnterEvent`, `PlayerBedLeaveEvent` | `player.bed_enter`, `player.bed_leave` | enter: yes | bed use, wake-up |
| `PlayerExpChangeEvent`, `PlayerPickupExperienceEvent` | `player.exp_change`, `player.pickup_experience` | pickup: yes | `game/entities/orb.rs` |
| `FoodLevelChangeEvent` | `player.food_level` | yes | `plank-game` `living/food` |
| `PlayerItemConsumeEvent` | `player.consume` | yes | `interaction/consume` finish |
| `EntityRegainHealthEvent` | `entity.regain_health` | yes | `living/damage.rs` `heal` |
| `EntityPotionEffectEvent` | `entity.potion_effect` | yes | `living/effects` add and remove |
| `EntityCombustEvent` | `entity.combust` | yes | fire ticks set from lava, fire, burning arrows |
| `EntityResurrectEvent` | `entity.resurrect` | yes | `living/damage.rs` `check_totem` |
| `PlayerItemDamageEvent`, `PlayerItemBreakEvent` | `player.item_damage`, `player.item_break` | damage: yes | `inventory/durability.rs` `hurt_and_break` |
| `PlayerCommandSendEvent` | `player.command_send` | no (the tree can shrink) | the `commands` packet at join and on op changes |
| `AsyncTabCompleteEvent` | `player.tab_complete` | yes | `commands/suggest` |
| `PlayerChannelEvent` / plugin messages | (channels) | n/a | `game/channels.rs` (done) |

### Blocks and the world

| Paper event | Hook id | Cancel | Point |
|---|---|---|---|
| `BlockDamageEvent`, `BlockDamageAbortEvent` | `block.damage`, `block.damage_abort` | damage: yes | `interaction/dig.rs` start and abort |
| `BlockDropItemEvent` | `block.drop_items` | yes | `loot` drops of `destroy_block` |
| `BlockExpEvent` | `block.exp` | no (amount) | ore experience on break |
| `BlockCanBuildEvent` | `block.can_build` | no (result) | `place.rs` `can_place` |
| `SignChangeEvent` | `block.sign_change` | yes | `game/interaction/sign.rs` |
| `BlockPhysicsEvent` | `block.physics` | yes | `world::updater` neighbour updates (subscribers only) |
| `BlockFromToEvent` | `block.flow` | yes | `fluids` spread |
| `BlockRedstoneEvent` | `block.redstone` | no (new current) | `redstone` power changes |
| `BlockPistonExtendEvent`, `BlockPistonRetractEvent` | `block.piston_extend`, `block.piston_retract` | yes | `piston` move start |
| `BlockGrowEvent`, `BlockSpreadEvent`, `BlockFormEvent`, `BlockFadeEvent` | `block.grow`, `block.spread`, `block.form`, `block.fade` | yes | `growth`, `environment` (snow, ice, coral, concrete) |
| `LeavesDecayEvent` | `block.leaves_decay` | yes | `growth` leaves |
| `MoistureChangeEvent` | `block.moisture` | yes | farmland |
| `SpongeAbsorbEvent` | `block.sponge_absorb` | yes | `fluids/sponge.rs` |
| `CauldronLevelChangeEvent` | `block.cauldron_level` | yes | cauldron rules |
| `StructureGrowEvent`, `BlockFertilizeEvent` | `world.structure_grow`, `block.fertilize` | yes | `interaction/bone_meal.rs`, sapling growth (Paper's tree capture is already ported) |
| `BlockIgniteEvent`, `BlockBurnEvent` | `block.ignite`, `block.burn` | yes | `fire` |
| `BlockExplodeEvent`, `EntityExplodeEvent`, `ExplosionPrimeEvent` | `block.explode`, `entity.explode`, `entity.explosion_prime` | yes (block list editable) | `world/explosion.rs` |
| `TNTPrimeEvent` | `block.tnt_prime` | yes | TNT ignition |
| `NotePlayEvent` | `block.note_play` | yes | note blocks |
| `BlockDispenseEvent` | `block.dispense` | yes | dispenser behaviours |
| `InventoryMoveItemEvent` | `inventory.move_item` | yes | hoppers |
| `EntityChangeBlockEvent` | `entity.change_block` | yes | falling blocks landing and starting |
| `EntityInteractEvent`, `PlayerInteractEvent` (`PHYSICAL`) | `entity.interact`, `player.interact_physical` | yes | pressure plates, tripwire, farmland trample |
| `PlayerBucketFillEvent`, `PlayerBucketEmptyEvent` | `player.bucket_fill`, `player.bucket_empty` | yes | `interaction/bucket.rs` |
| `WeatherChangeEvent`, `ThunderChangeEvent` | `world.weather`, `world.thunder` | yes | `world_state/weather.rs` |
| `TimeSkipEvent` | `world.time_skip` | yes | `/time`, sleeping |
| `ChunkLoadEvent`, `ChunkUnloadEvent` | `chunk.load`, `chunk.unload` | no (post-events) | `game/chunks` |
| `WorldSaveEvent` | `world.save` | no (post-event) | autosave, `/save-all` |

### Entities, items and menus

| Paper event | Hook id | Cancel | Point |
|---|---|---|---|
| `ItemSpawnEvent` | `item.spawn` | yes | `spawn_item` |
| `ItemMergeEvent` | `item.merge` | yes | `entity/item.rs` merging |
| `ItemDespawnEvent` | `item.despawn` | yes | item lifetime end |
| `ProjectileLaunchEvent` | `projectile.launch` | yes | `interaction/shoot` |
| `ProjectileHitEvent` | `projectile.hit` | yes | `entity/projectile` hit handling |
| `PlayerPickupArrowEvent` | `player.pickup_arrow` | yes | `projectile/arrow.rs` `player_touch` |
| `EntityDamageByEntityEvent` (melee) | `entity.damage` | yes | `game/combat` attack, through the same damage hook |
| `PlayerEggThrowEvent` | `player.egg_throw` | no (hatching) | egg hit (chicks arrive with M11) |
| `InventoryOpenEvent`, `InventoryCloseEvent` | `inventory.open`, `inventory.close` | open: yes | `game/containers.rs` (an entity container's open is wired; block menus and close are not) |
| `InventoryClickEvent`, `InventoryDragEvent` | `inventory.click`, `inventory.drag` | yes | `menu` clicks |
| `PrepareItemCraftEvent`, `CraftItemEvent` | `inventory.prepare_craft`, `inventory.craft` | craft: yes | crafting menus |
| `FurnaceSmeltEvent`, `FurnaceBurnEvent`, `FurnaceExtractEvent` | `block.furnace_smelt`, `block.furnace_burn`, `block.furnace_extract` | smelt, burn: yes | furnace block entities |
| `BrewEvent`, `BrewingStandFuelEvent` | `block.brew`, `block.brewing_fuel` | yes | brewing stands |

## Gaps of the skeleton

- `player.death` cannot be cancelled (Paper can cancel it and keep the player alive); drops can
  only be kept or dropped as a whole, not edited item by item.
- `player.interact` does not resend a door's other half or a cake eater's health after a cancel.
- `block.place` covers block items on the `ItemStack.useOn` path; buckets, bone meal (Paper's
  `BlockFertilizeEvent`), tools that transform blocks and placements without capture (lily pads)
  are planned rows. Reverting does not restore a replaced block entity.
- `entity.damage` changes the step's amount before armor and absorption; Paper's damage
  modifiers (armor, resistance, absorption, blocking) are not exposed.
- `player.drop_item` asks after the item's motion was drawn but before the item entity takes an
  entity id; Paper's cancelled item had one.
- Only the level worked on gets hooks a test installs late; production installs them at start
  for every level.
