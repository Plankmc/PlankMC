# ADR 0010: Entities and POI storage

- Status: Accepted (2026-11-15), amended by [ADR 0020](0020-entities-living-and-damage.md)
  (items, experience orbs, falling blocks and primed TNT are simulated; static kinds are paired
  from their stored keys and still written back byte for byte)

## Context

Besides `region/`, a 26.3 world stores entities in `entities/r.X.Z.mca` (one record per chunk:
`{DataVersion, Position, Entities}`) and points of interest (beds, workstations, bells, portals,
lodestones, beehives) in `poi/r.X.Z.mca`, one record per chunk with a compound per section.

M3 creates no entities and edits no blocks, so it **touches neither folder** (D8): both are left
byte for byte as Paper wrote them, and the persistence tests assert that. This ADR fixes the
rules for the milestones that will write them (dropped items in M7/M10, block interaction in
M7), so that nothing written before then has to be revisited.

## Decision

### Entities

- **Never write an entity chunk whose on-disk contents Plank has not read first.** A chunk's
  entity data is in one of four states: not loaded, loading (with entities waiting to be added),
  loaded, or unwritable (read error, bad NBT, refused `DataVersion`, or a terrain chunk that is
  not used, [ADR 0009](0009-persistence-safety.md)). Only loaded chunks are
  written; unwritable ones never are. This follows vanilla, not Paper's lossy handling of failed
  loads.
- **Read the entity slot in the same IO job as the terrain slot**, whether the terrain came from
  disk or from the generator: a terrain chunk can be missing while its entity slot holds data.
- **Opaque entities are kept in disk order.** Entities Plank does not simulate are written back
  byte for byte as read, in their original order, with new entities appended. An entity entering
  a chunk that is still loading is queued and merged after the disk entities (deduplicated by
  UUID), which matches vanilla's union and Paper's merge order.
- **An empty list is one `clear()`.** When a chunk's entity list becomes empty, its slot is
  cleared once (offset 0, sectors freed, external `.mcc` deleted), as vanilla and Paper do; a
  clear never creates a region file. A chunk's membership is `floor(Pos) >> 4` at save time.
- Entity chunks use the same `RegionFile` implementation, the same `DataVersion` gate
  ([ADR 0009](0009-persistence-safety.md)) and the configured `region-file-compression`.

### POI

- **Edited sections are rewritten with `Valid:0b`.** When Plank changes blocks in a section that
  already exists in `poi/`, it rewrites that section with `Valid:0b`, keeps the records at
  positions it did not change and drops the records whose block changed. Vanilla and Paper
  rebuild a `Valid:0b` section from the blocks with their own table the next time the chunk
  becomes FULL; a `Valid:1b` section is trusted forever, so leaving it untouched would make the
  drift permanent. Mojang's own datafixer uses the same mechanism to force a rebuild.
- Sections that do not exist in `poi/` need nothing: vanilla builds them from the palette on load.
- **Delete the POI entry of a chunk Plank deletes or regenerates.**
- Keeping full POI records in Plank (`Valid:1b`, mirroring vanilla's per-block updates) waits for
  villagers, portal linking, bees or lodestones; even then `Valid:0b` for edited sections remains
  a cheap safety net.

### M11e PO amendment (villages)

Villagers hold tickets on beds, job sites and meeting points, so Plank now owns the POI
records it reads:

- A loaded section keeps its `Valid` flag and every record's `free_tickets`; a `Valid:1b`
  section is trusted and never rebuilt.
- A `Valid:0b` (or absent-`Valid`) section is rebuilt from its blocks when its chunk becomes
  FULL, keeping the stored record (type and tickets) at every position that still holds a
  point of interest, exactly like vanilla's `PoiSection.refresh`; the section is then
  `Valid:1b`.
- A section Plank changes is written back `Valid:1b` with its records (`pos`, `type`,
  `free_tickets`), preserving unknown root, section and record keys and records of unknown
  types.
- Ticket counts stay in `0..=max_tickets`: acquiring at zero and releasing at capacity fail.
- The M7 invalidation above stays as the fallback for records Plank cannot read.

### v1.0 amendment (records that are not loaded)

Vanilla reads a missing POI section from disk at once, so it never answers "I do not know".
Plank reads in worker threads:

- A chunk's terrain, entities and POI record are read by one request and delivered together, the
  POI record last. The game never sees the terrain without the stored tickets. A record that
  cannot be read leaves the terrain usable and is not written.
- A load sees a POI write that still waits or failed, as it does for entities.
- "Not loaded" is an answer of its own (`PoiManager::exists` is `None`, `is_loaded` is false). A
  villager keeps its memory then.
- A villager that gives back a place (death, conversion, unreachable) whose records are not
  loaded makes the chunk be read once; the ticket is freed and stored, and the chunk is not kept.
  A release still waiting when the server stops is lost.
- Searches look at loaded records only (see [`known-differences.md`](../known-differences.md)).

### M3

M3 implements none of the above, because it needs none of it: Plank opens neither `entities/` nor
`poi/` for writing, and opaque entities are not sent to clients. The `entities` list that proto
chunks carry in `region/` is dropped when a flat chunk replaces the proto, together with the rest
of the proto's terrain.

## Consequences

- Worlds round-trip through Plank without losing a single entity or POI record.
- Until entities exist in Plank, mobs and items stored in a world are invisible to players on
  Plank (see [`known-differences.md`](../known-differences.md)) and frozen, exactly as if their
  chunks were unloaded.
- Villager claims (`free_tickets`) of an edited section are reset when Paper rebuilds it, so a
  second villager may claim the same bed or workstation; this is the accepted cost of the
  `Valid:0b` rule.
