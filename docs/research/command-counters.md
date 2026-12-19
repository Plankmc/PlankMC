# Command result counters

What every command returns (the value `execute store result` writes and the
value a caller sees) and what number its success or failure message shows,
read from the official 26.3 and 26.4 command classes and language files, and
compared with Plank's current behaviour. "Matches" means Plank already
returns and prints that number; "differs" rows are the fix list of this
package.

The shared mechanism is a per-target tracker: it sums the values tracked for
each target, remembers the only target and the only target with a non-zero
value, and counts targets in each group. A command's return value is that
sum. Its success message is dispatched either on the non-zero group (the
default: the message names the only changed target, or prints how many
changed) or on all targets (names the only target, or prints how many there
were). Where a command has a zero handler, dispatching with an empty group
fails with that message instead of succeeding. Commands that do not use a
tracker return their own count (a value, a size, or 1/0) as noted per row.

Between the versions, only `/effect` changes shape: 26.4 tracks every target
(0 for one that took nothing), returns the total applied or removed, prints
that total with the changed-target count in the new success keys, and fails
with single/multiple keys that name the target or count all targets when the
total is 0. Every other row below is the same in 26.3 and 26.4, apart from
wording that carries no number (for example the `the` insertions in the
scoreboard display-name keys).

## Tracker commands

| Command | Return value | Number in the message | Plank |
|---|---|---|---|
| `advancement grant\|revoke ... only\|from\|until\|through\|everything` | Sum over players of the advancements changed for that player | Single advancement: the changed players (named when one). Many: the selected advancement count, then the changed players (named when one). Failure (nothing changed) dispatches on all players: the only player named, or the player count | Matches, except the single-advancement failure sends the player count as text where the name belongs |
| `advancement ... only <advancement> <criterion>` | Changed players (one per newly awarded/revoked criterion) | Named when one changed, else the changed count; failure on all players as above | Matches dispatch; the multiple failure sends the count as text, not a number |
| `clear` | Total items removed | Single changed player named, else changed players | Matches (already correct) |
| `dialog show\|clear` | Players tracked (one each) | Named when one, else the player count (each tracked value is the total too) | Matches |
| `effect give` | Total effects applied | 26.3: changed targets (named when one), effect and seconds named. 26.4: total applied and changed targets. Failure: plain key in 26.3; single/multiple on all targets in 26.4 | Matches (already uses the shared tracker in both versions) |
| `effect clear` (all / one effect) | Total removed | As for give; the all form prints no total in 26.3 | Matches |
| `enchant` | Targets enchanted | Changed targets (named when one) | Matches: failures are tracked as 0, and a single target can still throw its named failure |
| `experience add` | Players (one tracked each, whatever the amount) | Amount, then changed players (named when one) | Matches |
| `experience set` | Players the set was accepted for (points past the level's need are rejected per player; levels always accept) | Amount, then the accepted players (named when one); failure `set.points.invalid` when none accepted | Differs: returns and prints all targets, counting the rejected ones |
| `forceload add\|remove <from> [to]` | Chunks whose forced ticket changed | Changed chunks (the chunk named when one, the count else); failure when none changed | Matches |
| `forceload remove all` | 0 | Dimension only | Matches |
| `forceload query` | Forced chunks listed, or 1 for a single forced chunk | Count and list, or the chunk; no forced chunks is a failure message, not an error | Matches |
| `give` | Players given to (one tracked each) | The requested count, the item, then the players (named when one) | Matches |
| `item` (replace/modify) | Total items placed or taken across targets and slots | Target counts by the same dispatch | Matches (already correct) |
| `kill` | Targets (one tracked each) | Named when one, else the target count | Matches |
| `loot` (give/spawn/insert/replace) | Stacks handed out or placed (one tracked per stack) | The only stack's item count and name, else the stack count; the table id joins in the `_with_table` forms | Matches (its own small tracker has the same sums) |
| `playsound` | Players who actually hear it: same level as the source, within the sound's range for the volume, or clamped to `minVolume` past it | Sound, then the hearers (named when one); failure `playsound.failed` (too far) when none hear it | Differs: sends to and counts every target present, and never fails |
| `recipe give\|take` | Total display entries changed, summed over players | That total, then the changed players (named when one); failure when the total is 0 | Matches by hand; moved to the shared tracker type with the fixes |
| `scoreboard players set` | The set value times the number of holders (each holder tracks the value) | Non-zero dispatch on the value: with value 0 the multiple form prints 0 holders; otherwise the named holder or the holder count, with the objective and value | Differs: returns the holder count and prints the add form's arguments |
| `scoreboard players add\|remove` | Sum of the holders' resulting scores (each tracks its new score) | Any-target dispatch: named holder with its resulting score when one holder, else the holder count | Differs: returns the holder count |
| `scoreboard players operation` | Sum of the targets' resulting scores, after every source ran | Any-target dispatch: named target with its resulting score, else the target count | Differs: returns the target count (the message already follows the any-target dispatch) |
| `scoreboard players reset` (all / one objective) | Holders (one tracked each) | Named holder or holder count; the specific form also prints the objective (named, or before the count) | Differs in the specific form's arguments: the objective is missing, so the count lands in its place |
| `scoreboard players enable` | Holders unlocked (a locked trigger score becomes enabled; already-enabled ones are not tracked) | Unlocked holders (named when one); failure `enable.failed` when none was locked | Differs: counts every holder and never fails |
| `scoreboard players display name\|numberformat` (set/clear) | Holders (one tracked each; the score is created when missing) | Named holder or holder count, with the objective | Matches |
| `scoreboard players get` | The holder's score value | Holder, value, objective. No score is an error (`get.null`: objective name, holder), not a 0 | Differs: returns the holder count and answers 0 for a missing score |
| `scoreboard players list` | All tracked holders; for one holder, its number of scored objectives | Holder count and names, or per-holder entries | Differs for one holder: returns the holder count instead of the entry count |
| `spawnpoint` | Players (one tracked each) | Position and rotation, then the named player or the player count | Matches |
| `swing` | Living targets swung (non-living tracked as 0) | Swung targets (named when one); failure `swing.failed.notliving` when none swung | Matches |
| `tag add\|remove` | Targets changed | Changed targets (named when one); failure when none changed | Matches |
| `tag list` | Distinct tags across the targets (not the tracker total) | Non-zero dispatch on each target's tag count (an empty union therefore prints the multiple form with 0), the union size, and the tags | Matches |
| `team join` | Members added (leaving any previous team first, so joining the same team again counts) | Named member or member count, with the team | Matches |
| `team leave` | Members that were on a team | Changed members (named when one); no zero failure, so none changed prints the multiple form with 0 | Differs: counts every named member, member or not |
| `team empty` | Members removed from the team | The removed count and the team; error when already empty | Matches |
| `teleport` (to entity / to position) | Targets (one tracked each) | Named target(s) and destination; the multiple form prints the target count | Matches |
| `title clear\|reset\|times\|title\|subtitle\|actionbar` | Players (one tracked each) | Named player or player count | Matches |
| `transfer` | Players sent the transfer packet (one tracked each) | Named player or player count, with host and port; failure `transfer.error.no_players` when there are none | Matches |

## Non-tracker commands

These return a value of their own; the message number, where there is one,
is that same value unless noted.

| Command | Return value | Plank |
|---|---|---|
| `attribute ... get` / `base get` / `modifier value get` | The (scaled) integer of the value asked for; the message prints the unscaled value | Matches |
| `attribute ... base set\|reset`, `modifier add\|remove` | 1 on success; failures for a missing attribute, a present modifier, or no such modifier | Matches |
| `ban`, `ban-ip`, `deop`, `kick`, `op`, `pardon`, `pardon-ip` | 1 on success, the named failure otherwise (`kick` counts its one target the same way) | Matches |
| `banlist` | Entries shown (0 with the none message) | Matches |
| `bossbar add\|remove` | Boss bars existing after the operation | Differs: returns 1 |
| `bossbar get value\|max` | The value / maximum | Differs: returns 1 |
| `bossbar get visible` | 1 visible, 0 hidden | Differs: returns 1 |
| `bossbar get players` | Players on the bar | Differs: returns 1 |
| `bossbar list` | Bars listed | Matches |
| `bossbar set visible\|color\|style\|name` | 0 on success; the unchanged failure when nothing would change (the name form has one too) | Differs: returns 1, and the name form never fails as unchanged |
| `bossbar set value\|max` | The new value / maximum; unchanged failure when equal | Differs: returns 1 |
| `bossbar set players` | Players on the bar after the set; unchanged failure when the set is the same | Differs: returns 1 |
| `clone`, `fill` | Blocks placed (the message prints the same count); failure when 0 | Matches |
| `damage` | 1; the invulnerable failure when the target took no damage | Matches |
| `data modify` | Values changed at the path; `merge` 1; `remove` values removed; failures when nothing changed | Matches |
| `data get` | No path: 1. With a path: the numeric value floored, a list/compound length, a string length (UTF-16 units), or the scaled floor | Matches |
| `defaultgamemode` | Players whose mode the forced default actually changed (0 with forcing off) | Matches |
| `difficulty` | Query: the difficulty id. Set: 0 | Matches |
| `execute if\|unless` (boolean conditions) | 1 on pass | Matches |
| `execute if\|unless` (numeric conditions and `blocks`) | The count on an `if` pass (message `pass_count`); 1 on an `unless` pass | Matches |
| `execute store result\|success` | The subcommand's return (0 when it failed), resp. 1/0 for its success | Matches; this is what the counters above feed |
| `fillbiome` | Blocks whose biome changed (4x4x4 cells in 26.3, single blocks in 26.4); failure when none changed | Matches |
| `gamemode` | Players whose mode changed (already in the mode: not counted, no message for them) | Matches |
| `gamerule` | Query and set both return the rule's command result for the value (1/0 for booleans, the integer for integers) | Matches |
| `help` | 1 | Matches |
| `list` | Players online | Matches |
| `locate biome\|structure\|poi` | Distance in blocks to the found position (the message prints the position, the distance with it in the biome form) | Matches |
| `me`, `say` | 1 | Matches |
| `msg` (`tell`, `w`), `tellraw` | Targets messaged | Matches |
| `teammsg` (`tm`) | Teammates (plus the sender) messaged; no team is the `noteam` failure | Matches |
| `particle` | Viewers the particles were actually sent to (level and range checked); failure when 0 | Matches |
| `place feature\|structure\|jigsaw\|template` | 1 each | Matches |
| `random value`, `random reset` | The drawn integer; 1 for a reset | Matches |
| `ride` (mount/dismount), `rotate`, `spectate`, `stopwatch create\|restart\|remove`, `summon`, `setworldspawn`, `save-all`, `save-on`, `save-off`, `stop` | 1 each | Matches |
| `seed` | The seed narrowed to an int | Matches |
| `setidletimeout` | The minutes argument as given | Matches |
| `spreadplayers` | Positions given (on success) | Matches |
| `stopwatch query` | Elapsed seconds times the scale, narrowed to an int | Matches |
| `tick query` / `tick rate` | The tick rate narrowed to an int | Matches |
| `tick sprint`, `tick step`, `tick step stop`, `tick sprint stop` | 1 each | Matches |
| `tick freeze` / `tick unfreeze` | 1 / 0 | Matches |
| `time query` forms | The current value wrapped (`total % 2147483647`) | Matches |
| `time set` (absolute) | The ticks argument; `time add` returns the new total wrapped | Matches |
| `time ... pause\|resume\|rate` | 1, with already-paused/running/same-rate failures | Matches |
| `trigger add` | The score after adding | Differs: returns 1 |
| `trigger set` | The amount set | Differs: returns 1 |
| `trigger` (no mode) | The score after adding 1 | Differs: returns 1 and sets the score to 0 |
| `version` | 1 | Matches |
| `waypoint modify ...` | 0 | Matches |
| `waypoint list` | Transmitters listed (0 with the empty message) | Matches |
| `weather` | The duration as typed, or the -1 default marker when omitted (not the sampled duration) | Matches |
| `whitelist` on/off/reload | 1 | Matches |
| `whitelist list` | Whitelisted entries | Matches |
| `whitelist add\|remove` | Profiles changed; failure when none changed | Matches |
| `worldborder get` | Diameter narrowed to an int | Matches |
| `worldborder set` | Diameter change (`new - old`) narrowed to an int; `add` the amount added | Matches |

Plank-only commands (`plank`, `lockstep`) are not in the official trees and
keep their own returns (1, resp. their reply result); they are out of scope.
