# Proposal for the deferred rows of the known differences

Status: proposal for the owner to decide. `docs/known-differences.md` is not changed by it.

Every row of [`known-differences.md`](../known-differences.md) whose status is "Later", "v1.x"
or "v1.1" is listed once, in file order; "Line" is the row's line in that file when this
proposal was written. Rows marked "Intentional" or "Equivalent" that mention a later change are
left out.

Columns:

- **Noticed**: would a player notice it in normal survival play? *yes*, *no*, or *rare* (only
  in an unusual setup, a farm, PvP, or for operators and plugin authors).
- **Proposal**: *fix before 1.0*, *keep* (stays a known difference at 1.0, fixed when
  convenient), or *v1.1* (planned work for the next minor release).

## Summary

| Proposal | Rows |
|---|---|
| Fix before 1.0 | 4 |
| Keep as known difference | 100 |
| v1.1 | 19 |

The four rows proposed for 1.0 are a security surprise for operators (`rcon.ip`), game rules
that can be set but do nothing, bundles taking the wrong item, and the rest of `/execute`,
which the roadmap already lists as v1.0 work.

## Protocol, server and commands

| Line | Area | Difference | Noticed | Proposal | Why |
|---|---|---|---|---|---|
| 12 | Legacy server list ping | Pre-1.7 ping not answered | no | keep | Only clients older than 1.7 send it |
| 24 | Movement validation | No supporting-block resend after a correction, no sneaking edge back-off | rare | keep | The client already stops at edges; only visible after a rubber-band correction |
| 25 | Game rules | `player_movement_check`, `elytra_movement_check`, `locator_bar` and some `spawn_*` rules are settable but hard-coded | rare | fix before 1.0 | An operator who turns off patrols or traders sees no effect and no error; cheap to wire or to refuse |
| 28 | Packet limiter | The `place_recipe` override is not separate from the recipe-spam throttler | no | keep | Same protection, slightly different limit |
| 33 | Kick log line | Kicks logged as `lost connection: Disconnected` | no | keep | Log text only |
| 34 | Shutdown | No quit broadcasts while stopping | no | keep | Everybody is disconnected at the same moment |
| 36 | Datapacks | Built-in data only; worlds with packs are refused or copied | rare | v1.1 | Already planned on `feat/datapacks`; the copy guard protects worlds |
| 42 | Available commands | Partial `/execute`, no `fillbiome` and a few others | rare | fix before 1.0 | The roadmap lists the rest of `/execute` as remaining v1.0 work; command blocks and operators rely on it. `fillbiome` can wait for v1.1 |
| 48 | Leave message after `/kick` | Display name instead of plain name | rare | keep | Only differs with custom display names |
| 52 | Signed command arguments | `/msg`, `/say`, `/me` relayed unsigned | rare | v1.1 | Messages arrive and read the same; only chat reporting is affected |
| 53 | Unsigned commands that need signing | Run instead of refused under `enforce-secure-profile` | rare | v1.1 | Needs modified clients to matter; pairs with row 52 |
| 56 | `/setworldspawn` console text | Older English string on console and RCON | no | keep | Players get the same packet |
| 59 | `/give` pickup animation | No fake pickup item | rare | keep | Operators only; sound and result are the same |
| 60 | Block NBT in `/setblock` and `/fill` | SNBT merged into the saved compound | rare | keep | Operators only |
| 61 | Item sub-predicates (`/clear`) | Only `count`, `damage`, `custom_data` | rare | keep | Operators only; others fail with a clear error |
| 67 | `rcon.ip` | Not read; RCON binds to `server-ip` | rare | fix before 1.0 | An operator who limits RCON to localhost with `rcon.ip` silently exposes it on the public address: a security surprise, and a small fix |
| 68 | Console completion | None | no | keep | Console convenience |
| 228 | Commands | `/attribute` suggests no modifier ids; `run_function` does nothing | rare | keep | Operators only; functions need data packs |
| 488 | Forced chunks | No `forceload` | rare | v1.1 | Technical players use it for farms; worth adding with the player-techniques review |

## Blocks, ticks and redstone

| Line | Area | Difference | Noticed | Proposal | Why |
|---|---|---|---|---|---|
| 80 | Tier-2 block details | Rooted dirt tilling uses a stand-in loot table; command, structure and jigsaw block screens get no data | rare | keep | Hanging roots drop the same in normal play; the screens are creative-only |
| 84 | Enchantment effects | `run_function` does nothing; block and particle effects skipped in some evaluations | rare | keep | Vanilla enchantments barely use them; matters with data packs |
| 85 | Workstation menus | `interact_with_*` statistics missing; map post-processing on reaching a slot | rare | keep | Statistics screen only; the map result is the same |
| 105 | Entity redstone | Remaining entity-powered details | rare | keep | The common cases (plates, tripwire, targets, rails, sculk) work |
| 108 | Droppers and crafters filling containers | Shelves not filled | rare | v1.1 | Shelves are new and rarely automated; fix with the hopper row |
| 110 | Particles of block actions | No smoke, splash or jukebox note particles | yes | v1.1 | Visible but cosmetic; jukebox notes are the most seen |
| 120 | Unloading while frozen | Unloads idle chunks while `/tick freeze` | no | keep | Debug feature |
| 121 | View distance 2 | Different square at view distance 2 | rare | keep | Only servers set to view distance 2 |
| 122 | Debug subscriptions | Only `neighbor_updates`; op checks per tick | no | keep | Debug feature |
| 125 | Comparator updates on shift-clicks | One update fewer for dispenser and crafter quick moves | no | keep | Comparator output and timing are the same |
| 129 | `/setblock` with `moving_piston` | Common keys only | no | keep | Command-only edge case |
| 159 | Hoppers | Do not reach the remaining blocks (shelves) | rare | v1.1 | Same work as row 108 |
| 160 | Jukeboxes | No note particles; 1011 sent twice when a playing jukebox breaks | yes | v1.1 | Cosmetic; same work as row 110 |
| 161 | Detector rails / big dripleaf | Leaf-to-stem conversion and support loss not routed | rare | keep | Only odd dripleaf setups |
| 520 | Fresh block entities of game-master blocks | New spawners and command blocks saved with common keys | no | keep | Creative and operator blocks |
| 521 | Sculk listeners after a chunk loads | Registered one tick late | no | keep | One tick after load |

## Entities, players and combat

| Line | Area | Difference | Noticed | Proposal | Why |
|---|---|---|---|---|---|
| 203 | Spawn protection in projectile rules | Callers pass no protection and survival | rare | keep | Only projectiles inside spawn protection |
| 204 | Projectile hits through the player port | Fireballs, skulls and bullets run no post-attack effects | rare | keep | Thorns against ghasts and blazes only |
| 205 | Small fireballs and Wind Burst | Small fireballs not redirectable, as vanilla (Wind Burst runs inside the attack since 2026-12-23) | rare | keep | Same as vanilla |
| 206 | Riptide, rockets and spin attack | Spin attack plain 8 damage; rocket boost not on server motion | rare | v1.1 | Riptide PvP notices the damage; gliding works |
| 207 | Projectile details | Arrow custom names, bubble push on the first tick, sleeping owners | no | keep | Edge cases |
| 211 | Static entities | Paper's hanging and armor stand events missing; display, marker and interaction entities not sent | rare | v1.1 | Display entities come from commands and data packs; ship with data packs |
| 212 | Armor stand effects | `/effect` on a stand reports differently | no | keep | Command feedback only |
| 214 | Lightning | No `BlockRedstoneEvent` for a struck rod | no | keep | Plugin-facing only |
| 217 | Mobs: zombie, husk, skeleton | Gaps as listed in Mobs (M11a) | rare | keep | Gaps are listed per row below |
| 218 | Mobs: cow, chicken | Gaps as listed in Mobs (M11a) | rare | keep | Same |
| 219 | Mobs: armadillo | Separate random for the idle choice; scared freeze not modelled | no | keep | Cosmetic |
| 223 | Item exit after a nether portal | Exit position differs | rare | keep | Item sorters through portals only |
| 225 | Swimmers' boxes in combat | Standing box for reach, arrows and pickups of swimming or crawling players | rare | v1.1 | Arrows can hit above a swimming player; water and PvP only |
| 229 | Item use details | Drunk potion durations not scaled | rare | keep | Vanilla potions scale by 1 |
| 230 | Damage details | Bubble column particles, honey landing sound | rare | keep | Cosmetic |
| 231 | Death and respawn details | Extra `game_event 0`; simplified fuzz; off-hand glowstone anchor case | rare | keep | Edge cases |
| 232 | Explosion details | Loot from the level random; reloaded TNT loses its owner; no "TNT disabled" message | rare | keep | Drops are still statistically the same |
| 233 | Falling block details | Concrete trace uses outline shapes; dragon egg ignores the border | no | keep | Edge cases |
| 234 | Experience details | Orbs do not resend their value; `XpSeed` 0 | no | keep | Same experience given |
| 235 | Combat details | No idle timer; spectator camera; push motion to trackers | rare | keep | Minor visual |
| 236 | Effect details | Particle list resent; hunger in creative | no | keep | Minor |
| 237 | Lever click and primed TNT | Outbox order | no | keep | Packet order only |
| 248 | Teams | Mob teams and team-aware AI not modelled | rare | v1.1 | Teams are used by minigame servers, not plain survival |
| 255 | Activation range and spectators | Spectators count as players | no | keep | Performance detail |
| 260 | Item sub-predicates in `can_place_on`/`can_break` | Exact matchers only | rare | keep | Adventure-mode maps |
| 261 | Inline dialogs in text | NBT kept, hash can differ, client heals | no | keep | Self-healing |
| 262 | Holder-set tags in components | Tags not validated | no | keep | Unknown tags match nothing |
| 264 | Bundles | No insert/remove sounds; `bundle_item_selected` not modelled | yes | fix before 1.0 | Bundles are common in survival; taking out an item other than the one the player picked is a visible bug |
| 289 | A dead player's chunks | Stay loaded and sent until respawn | no | keep | Simulation already stops |
| 461 | Per-player spawn finder | New players start on the spawn block | rare | keep | Only the first join position |
| 500 | Spawn position | Same as row 461 | rare | keep | Same |
| 502 | Players saved dead | Placed at spawn with full health on load | rare | keep | Only a crash while dead |

## Mobs

| Line | Area | Difference | Noticed | Proposal | Why |
|---|---|---|---|---|---|
| 279 | Spawn equipment details | No Halloween rolls | rare | v1.1 | Only around 31 October; small and seasonal |
| 282 | Reinforcement timing | Runs before the death sequence | no | keep | Same draws |
| 285 | Teams | Mob AI ignores teams | rare | v1.1 | Same work as row 248 |
| 286 | Mob details not modelled | Kill credit of mob killers; chicken flap; silent death; arrow decay | rare | keep | Cosmetic or edge cases |
| 287 | Mob pickup and death hooks | Hook limits | no | keep | Plugin-facing only |
| 302 | Despawn ranges | Not configurable | no | v1.1 | Configuration surface |
| 304 | Paper configuration | Spawn limits not configurable | rare | v1.1 | Operators tune these; defaults match Paper |
| 306 | Spawner details | Spawner `equipment` and passengers not applied | rare | keep | Custom spawners only |
| 310 | Trial spawner details | Default fields omitted; display draws | no | keep | Display only |
| 313 | Witch | Potion hook only cancels | no | keep | Plugin-facing only |
| 314 | Enderman | Carried-block game events; hook destination | rare | keep | Minor |
| 315 | Slime | Death sound volume, head pitch, fire flag, tick order | rare | keep | Minor |
| 316 | Magma cube and sulfur cube | Approximated attacker look and body-item rules | rare | keep | Minor |
| 317 | Squid | Plugins see `DROWNING` | no | keep | Plugin-facing only |
| 319 | Bat | Bats trigger plates and tripwire | rare | keep | Bats near tripwire are rare; small fix when convenient |
| 320 | Zombie family placement | Floors by block name | rare | keep | Same result on vanilla blocks |
| 321 | Generation details | Position-seeded values; drowned nautilus structure reason | rare | keep | Statistically the same |
| 331 | Hoglin and zoglin throw | No knockback event; no shield case | rare | keep | Minor |
| 332 | Hoglin hurt during its own tick | Detached AI writes | no | keep | Edge case |
| 333 | Hoglin idle trace | Two-ulp yaw difference | no | keep | Invisible |
| 335 | Zombie villager cure | Baby voice pitch | rare | keep | Cosmetic |
| 336 | Zombified piglin details | No anger-time hook; bed check | rare | keep | Minor |
| 337 | Drowned trace | Trace case not replayed | no | keep | Test coverage only |
| 338 | Shulker box and look | Box off the floor stays a cube | rare | keep | Minor |
| 339 | Shulker and its bullet, events | No game events, duplicate hook, riding shulkers | rare | keep | Shulker farms still work; riding shulkers is unusual |
| 340 | Shulker bullet attacked by a player | No player attack sounds | rare | keep | Cosmetic |
| 342 | Elder guardian curse | No hook; no teams | no | keep | Plugin-facing |
| 344 | Piglin bartering hooks | Cancel only | no | keep | Plugin-facing |
| 345 | Piglin item handling | No swing; tracking by position | rare | keep | Bartering works |
| 348 | Phantom spawn insomnia rule | Insomniac-only setting not read | no | keep | Paper setting |
| 353 | Silverfish, endermite, skeleton variants | Small tick-order details | no | keep | Minor |
| 354 | Pillager, vindicator, ravager, patrols | Patrols near villages; name tags (`Johnny`); control flags | rare | keep | Minor |
| 365 | Game events | Several sites do not emit (pistons, player equip, throwables landing) | rare | v1.1 | Sculk-based redstone that listens to pistons or snowballs fails; belongs to the player-techniques review |
| 366 | Wither details | No wither rose; star lifetime; resistance cap | rare | v1.1 | Wither rose farms are a known technique; same review |
| 367 | Breeze details | Shulker bullet not deflected | rare | keep | Minor |
| 368 | Creaking details | Gaze through glass; knockback while frozen | rare | keep | Minor |
| 369 | Ender dragon details | Part ids; blast knockback resistance; teams | rare | keep | The fight is complete |
| 370 | End crystals | Fight reaction queued | no | keep | Timing only |
| 371 | Warden details | No teams; digging warden and explosions | rare | keep | Minor |
| 373 | Villagers and sculk | Villagers do not hear vibrations | no | keep | Invisible in play |
| 381 | Dolphin treasure | Dolphin does not lead to a structure | rare | v1.1 | Needs the structure locator; some players feed dolphins to find treasure |
| 382 | Dolphin following a ridden vehicle | Goal cannot start | rare | keep | Cosmetic |
| 383 | Dolphin and mooshroom details | Sound fact; particles | rare | keep | Cosmetic |
| 384 | Animal rotation traces | One-ulp rotation differences | no | keep | Invisible |
| 387 | Camel mount details | 3 to 6 degree yaw at mounting | rare | keep | Barely visible |
| 396 | Raid iteration | Stored order; tick-late world view | no | keep | Invisible |
| 403 | POI acquisition retries | Retry cache of six | no | keep | Invisible |
| 404 | Trade acquisition event | Hook cannot replace the offer | no | keep | Plugin-facing |
| 405 | Cure reload | Effect not reapplied on load | rare | keep | Only across a restart mid-cure |
| 406 | Villager daily behavior | Chaser ties; stand-up search; first-tick bed check | rare | keep | Minor |

## Maps, world data and generation

| Line | Area | Difference | Noticed | Proposal | Why |
|---|---|---|---|---|---|
| 431 | Cartography table | Menu "built in another branch" | no | keep | Row 85 says the menu opens since v1.0, so this row looks stale; worth rechecking |
| 463 | Biome climate sampling | Per-point sampling | no | keep | Biomes are exact |
| 464 | Blending of old chunks | Not ported | rare | keep | Only worlds from much older versions, which Plank does not upgrade |
| 465 | Biome of a stored neighbour | Noise biomes for stored neighbours | rare | keep | Border of imported or upgraded worlds only |
| 469 | The end fight | Reaction timing | no | keep | The fight is complete |
| 490 | Loot random sequences | Restart from the seed each session | rare | keep | Loot stays random; only exact replays differ |
