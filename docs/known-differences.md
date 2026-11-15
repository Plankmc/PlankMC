# Known differences from Paper

Differences found by the differential tests (Paper `26.3-251-main@da964e3`) or by inspection.
Each one is either intentional or scheduled; nothing here is unknown.

| Area | Paper | Plank | Status |
|---|---|---|---|
| Status `version.name` | `Paper 26.3` | `26.3` | Intentional (server branding) |
| Brand (`minecraft:brand`) | `Paper` | `Plank` | Intentional |
| `chat_type` registry | Adds `paper:raw` (with data, sorted by path between `msg_command_outgoing` and `say_command`) | Vanilla entries only | Intentional until the chat API exists; chat type ids after index 3 therefore differ |
| Heightmap order in chunk packets | Hash-map order (observed `1, 5, 4`) | `1, 4, 5` | Equivalent; tests compare order-insensitively |
| Chunk sending | Moonrise loader: no `chunk_batch_start/finished`, rate-limited by config; 473 chunks at view distance 10 | Vanilla `PlayerChunkSender`: batches paced by client feedback; 385 chunks at view distance 10 (vanilla shape) | To revisit with the chunk system (M3) |
| Join sequence | Also sends recipes, entity event (op level), recipe book, server data, inventory contents, join message, chunk cache radius, simulation distance, a second level-info burst, post effects, commands, entity data, advancements, health, experience, attributes | Login, difficulty, abilities, held slot, position, level info, game event 13, ticking state/step, chunk center, tab list | Filled in as features land (M4–M7) |
| `login.levels` | All dimensions (overworld, nether, end) | Overworld only | Until more dimensions exist |
| Online mode | Supported | Refused with a message | M5 |
| Movement validation | Vanilla + Paper checks (moved too quickly, one position packet per tick) | Not validated | M4 |

## World lab

Difference categories that `worldlab` (`crates/plank-worldlab`, see `docs/testing.md`) labels
"known" instead of failing a comparison. `Scope` is `disk`, `net` or `*`; `Category` is a token
from the report (`blocks.state`, `light.sky.state`, `chunk.only_left`, ...). Rows are added only
after a real run, and only with an explanation.

| Scope | Category | Reason | Status |
|---|---|---|---|
| net | `chunk.only_left` | Plank's view area uses a one-chunk buffer (157 chunks at view distance 6, 385 at 10) where vanilla's `ChunkTrackingView` uses two (213 / 473); Paper's Moonrise loader also leaves out some corner chunks. Plank switches to vanilla's buffer in M3. | M3 |
| net | `chunk.only_right` | Plank's view area uses a one-chunk buffer (157 chunks at view distance 6, 385 at 10) where vanilla's `ChunkTrackingView` uses two (213 / 473); Paper's Moonrise loader also leaves out some corner chunks. Plank switches to vanilla's buffer in M3. | M3 |
