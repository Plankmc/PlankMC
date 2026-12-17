# Protocol notes (26.3, protocol 777)

Facts verified against the decompiled 26.3 server and/or Paper's actual output. Field layouts
live in `crates/plank-protocol/src/packets/`; this file records the non-obvious parts.

## Primitives

- VarInt ≤ 5 bytes, VarLong ≤ 10. Frame length prefix ≤ 3 bytes (max 2,097,151); empty frames
  are rejected.
- Strings: VarInt byte length + UTF-8. Limits count **UTF-16 units**; the reader first rejects
  byte lengths above `max * 3`.
- `Optional<T>` = bool + value. Collections = VarInt count + elements.
- `BitSet` in light data is `ByteBufCodecs.BIT_SET`: VarInt byte count + `BitSet.toByteArray()`
  (little-endian bytes, trailing zeros trimmed), **not** a long array.
- Network NBT has no root name; an absent value is a single `TAG_End` (0x00).
- Leftover bytes after decoding a packet are an error.

## Compression

- Data length 0 = uncompressed body. Packets below the threshold must be sent that way.
- With validation on (server side), a compressed packet declaring a size below the threshold,
  or above 8 MiB, is rejected; the inflated size must match the declared size.

## Login

- `login_finished` = GameProfile **plus a session UUID** (new in 26.x), shared by all
  connections of a server session.
- Offline UUID: `UUID.nameUUIDFromBytes("OfflinePlayer:" + name)`.
- Login disconnect reasons are JSON text; configuration/play disconnects are NBT text.

## Configuration

Order (vanilla and Paper): `custom_payload` (brand) → `update_enabled_features`
(`minecraft:vanilla`) → `select_known_packs` (`minecraft:core:26.3`) → *client answers* →
32 × `registry_data` → `update_tags` → `finish_configuration` → *client acknowledges*.

- The client's known-packs answer must equal the offered list exactly; then entries from the
  core pack are sent **without data**. Any other answer (modded or third-party clients) is
  not an error: vanilla then sends **every entry with its data** (network NBT from the
  registry's network codec). Plank converts the data generator's JSON to NBT for this path;
  network codecs ignore fields they do not know, and biomes are reduced to their network
  fields (`has_precipitation`, `temperature`, `temperature_modifier`, `downfall`,
  `attributes`, `effects`).
- Since 1.21.5 NBT lists may mix types: they are written as compound lists where every
  element that is not a plain compound is wrapped as `{"": value}`.
- Registry entry order defines numeric ids. Data-driven entries are ordered by their *resource
  file* identifier (`<registry>/<entry>.json`), and `Identifier.compareTo` compares the **path
  first**, then the namespace (Paper's `paper:raw` sorts between `msg_command_outgoing` and
  `say_command`).
- All 32 synchronized registries are sent even when empty.
- Tags are sent for every synchronized registry and every built-in registry that has tags.

## Play join

- `login` (play) carries a new `online_mode` boolean before `enforces_secure_chat`.
- `previous_game_mode` is `OPTIONAL_VAR_INT`: 0 = none, else id + 1.
- `set_default_spawn_position` is now `RespawnData`: dimension, position, yaw, pitch.
- `set_time` carries world clocks (`minecraft:world_clock` registry: overworld, the_end). The
  periodic one, every 20 server ticks, carries the game time alone.
- Game event 13 (`LEVEL_CHUNKS_LOAD_START`) is required to leave the loading screen.
- `accept_teleportation` echoes position and rotation (new in 26.x).
- The server rejects two position packets in the same tick, and checks "moved too quickly"
  against the position at the start of the tick.

## Chunks

- Section: `i16` non-air count, `i16` **fluid count** (new), block container, biome container.
- Containers: `u8` bits; palette (single: one VarInt; linear/hash-map: VarInt count + ids;
  global: nothing); then the raw longs **without** a length prefix.
- Block strategy: 0 bits single, 1–4 → 4-bit linear, 5–8 → hash map with exact bits, otherwise
  global with `ceil_log2(state count)` bits (16 in 26.3). Biomes: 0 single, 1–3 linear,
  otherwise global (`ceil_log2(67)` = 7 bits).
- Heightmaps: only `WORLD_SURFACE` (1), `MOTION_BLOCKING` (4), `MOTION_BLOCKING_NO_LEAVES` (5);
  `ceil_log2(height + 1)` bits, values never span longs.
- Light: `sections + 2` light sections. Like Starlight/Moonrise, Paper only sends light data
  from the section below the world up to one section above the highest non-empty section;
  missing sections above are treated as full sky light by the client.
